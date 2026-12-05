use super::*;
use crate::synthetic_ktx2::texture;
use crate::synthetic_package::Fixture;
use std::{cell::Cell, fs};

fn apply_with_state(
    selection: &Selection,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&'static str),
    state: &Path,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<()> {
    super::apply_with_state(
        selection,
        reviewed,
        cancelled,
        |phase, writes| {
            if writes.is_none() {
                progress(phase);
            }
        },
        state,
        available,
    )
}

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

fn recorded_workspace(state: &Path) -> PathBuf {
    let prep: serde_json::Value = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
    Path::new(prep["parent"].as_str().unwrap()).join(prep["child"].as_str().unwrap())
}

fn interrupt_before_backup_rename(s: &Selection, state_path: &Path) -> PathBuf {
    let id = preview(s, || false).unwrap().id;
    let intent = state_path.join(format!("{id}.publishing"));
    apply_with_state(
        s,
        &id,
        || intent.exists(),
        |_| {},
        state_path,
        platform::available,
    )
    .unwrap_err();
    intent
}

#[cfg(target_os = "linux")]
mod mount_namespace {
    include!("../../../tests/support/mount_namespace.rs");
}

#[cfg(target_os = "linux")]
#[test]
fn swap_preflight_adds_required_bytes_across_bind_mounts() {
    let Some(fixture) =
        mount_namespace::volume_fixture("swap_preflight_adds_required_bytes_across_bind_mounts")
    else {
        return;
    };
    let base = fixture.package("base", &[]);
    fixture.package("common", &[]);
    fs::create_dir("/view").unwrap();
    rustix::mount::mount_bind(&fixture.0, "/view").unwrap();
    let base = Root::open(&base, false).unwrap();
    let common = Root::open(Path::new("/view/common"), false).unwrap();
    assert_eq!(
        check_publish_volume(&base.dir, &common.dir)
            .unwrap_err()
            .kind(),
        io::ErrorKind::CrossesDevices
    );

    let payload = Content {
        size: platform::available(&base.dir).unwrap() / 2 + 1,
        hash: String::new(),
    };
    let jobs = [&base, &common].map(|root| Swap {
        package: "package",
        staged_path: "texture",
        installed_path: "texture",
        root,
        modified: SystemTime::UNIX_EPOCH,
        before: &payload,
        after: &payload,
    });
    for job in &jobs {
        check_swap_space(std::slice::from_ref(job)).unwrap();
    }
    assert_eq!(
        check_swap_space(&jobs).unwrap_err().kind(),
        io::ErrorKind::StorageFull
    );
}

#[cfg(target_os = "linux")]
#[test]
fn retention_parent_requires_the_package_and_parent_to_share_a_mount() {
    let f = Fixture::new();
    let package = Root::open(&selection(&f).source, false).unwrap();
    assert!(swap::retention_parent(&package).is_ok());
    // procfs is an existing mount boundary; the preflight only reads its metadata.
    let mount = Root::open(Path::new("/proc"), false).unwrap();
    assert_eq!(
        swap::retention_parent(&mount).unwrap_err().kind(),
        io::ErrorKind::CrossesDevices
    );
}

#[cfg(target_os = "linux")]
#[test]
fn retention_permissions_cover_parent_sync_and_directory_creation() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("SKIP: directory permission test requires an ordinary user");
        return;
    }

    let f = Fixture::new();
    let mut s = selection(&f);
    let installed = f.0.join("installed");
    fs::create_dir(&installed).unwrap();
    fs::rename(&s.source, installed.join("aircraft")).unwrap();
    s.source = installed.join("aircraft");
    let leaf = swap::retention_path(&s.source);
    let state = f.0.join("state");
    let id = preview(&s, || false).unwrap().id;
    let apply = || apply_with_state(&s, &id, || false, |_| {}, &state, platform::available);
    let chmod =
        |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();

    for (parent_mode, child_mode) in [
        (0o500, None),
        (0o500, Some(0o500)),
        (0o500, Some(0o600)),
        (0o100, Some(0o700)),
    ] {
        if let Some(mode) = child_mode {
            fs::create_dir(&leaf).unwrap();
            chmod(&leaf, mode);
        }
        chmod(&installed, parent_mode);
        let reviewed = preview(&s, || false);
        let applied = apply();
        chmod(&installed, 0o700);
        for error in [reviewed.err().unwrap(), applied.unwrap_err()] {
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
            assert!(
                error.to_string().contains(leaf.to_str().unwrap()),
                "{error}"
            );
        }
        assert!(!s.output.exists() && !state.join(format!("{id}.json")).exists());
        assert_eq!(leaf.exists(), child_mode.is_some());
        if child_mode.is_some() {
            fs::remove_dir(&leaf).unwrap();
        }
    }

    fs::create_dir(&leaf).unwrap();
    chmod(&leaf, 0o700);
    chmod(&installed, 0o500);
    let applied = apply();
    chmod(&installed, 0o700);
    applied.unwrap();
    assert!(s.output.join("BACKUP-COMPLETE").is_file());
}

#[cfg(target_os = "linux")]
#[test]
fn retention_aliases_require_the_same_backing_directory() {
    let fixture = Fixture::new();
    let roots = inventory::source_roots(&[
        fixture.package("group/base", &[]),
        fixture.package("GROUP/common", &[]),
    ])
    .unwrap();
    let check = || validate_retention(&roots, &[], None);
    // Both retention names fold alike, but their backing parents are distinct.
    assert!(check().unwrap_err().to_string().contains("overlap"));
    for path in retention_paths(&roots) {
        fs::create_dir(path).unwrap();
    }
    assert!(check().unwrap_err().to_string().contains("overlap"));
}

#[test]
fn collection_recovery_keeps_alias_views_out_of_the_recovered_package_set() {
    let f = Fixture::new();
    let s = selection(&f);
    let state_path = f.0.join("state");
    let intent = interrupt_before_backup_rename(&s, &state_path);
    let workspace = recorded_workspace(&intent);
    let collection = crate::workflow::collection::discover(&s.source, || false).unwrap();
    let mut guard = collection.guard(&s).unwrap();
    // Two held views of one package, without requiring a private mount namespace.
    guard.protected.push(Root::open(&s.source, false).unwrap());
    let roots = inventory::source_roots(&s.sources().unwrap()).unwrap();
    let state = Root::open(&state_path, true).unwrap();
    let recover = |guard: &Guard<'_>| {
        staging::recover(
            &state.dir,
            &state_path,
            &roots,
            &roots,
            &|| Ok(()),
            Some(guard),
        )
    };
    let mut check_conflict = |path: &Path| {
        fs::create_dir_all(path).unwrap();
        guard.protected.push(Root::open(path, false).unwrap());
        assert!(recover(&guard).unwrap_err().to_string().contains("overlap"));
        assert!(intent.exists() && workspace.exists() && !s.output.exists());
        guard.protected.pop();
    };
    check_conflict(&s.output.with_file_name(".msfs-downscale-staging"));
    #[cfg(target_os = "linux")]
    for path in retention_paths(&roots) {
        check_conflict(&path);
    }
    assert!(recover(&guard).unwrap());
    assert!(s.output.join("BACKUP-COMPLETE").is_file());
    assert!(!workspace.exists() && !intent.exists());
}

#[test]
fn recovery_never_publishes_a_backup_into_a_sibling_retention_directory() {
    let f = Fixture::new();
    let s = selection(&f);
    let state_path = f.0.join("state");
    let intent = interrupt_before_backup_rename(&s, &state_path);
    let original_record = fs::read(&intent).unwrap();
    let workspace = recorded_workspace(&intent);
    let original = fs::read(s.source.join("panel.ktx2")).unwrap();
    let sibling = f.package("external/sibling", &[]);
    let private = sibling.with_file_name(".msfs-downscale-retained");
    fs::create_dir(&private).unwrap();
    let private = Root::open(&private, true).unwrap();
    let destination = private.existing.join("backup");
    let mut record: serde_json::Value = serde_json::from_slice(&original_record).unwrap();
    record["destination"]["path"] = serde_json::json!(destination);
    record["destination"]["parent_id"] = identity(&private.dir).unwrap().into();
    let redirected = serde_json::to_vec(&record).unwrap();
    fs::write(&intent, &redirected).unwrap();

    let collection = crate::workflow::collection::discover(&s.source, || false).unwrap();
    let mut guard = collection.guard(&s).unwrap();
    guard.protected.push(Root::open(&sibling, false).unwrap());
    let roots = inventory::source_roots(&s.sources().unwrap()).unwrap();
    let state = Root::open(&state_path, true).unwrap();
    let recover = || {
        staging::recover(
            &state.dir,
            &state_path,
            &roots,
            &roots,
            &|| Ok(()),
            Some(&guard),
        )
    };
    let error = recover().unwrap_err();
    assert!(error.to_string().contains("private workspace"), "{error}");
    assert!(fs::read_dir(&private.existing).unwrap().next().is_none());
    assert_eq!(fs::read(&intent).unwrap(), redirected);
    assert_eq!(
        fs::read(workspace.join("package/originals/aircraft/panel.ktx2")).unwrap(),
        original
    );

    fs::write(&intent, original_record).unwrap();
    assert!(recover().unwrap());
    assert!(!workspace.exists() && !intent.exists());
    assert_eq!(
        fs::read(s.output.join("originals/aircraft/panel.ktx2")).unwrap(),
        original
    );
    assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), original);
}

#[test]
fn private_backup_destinations_are_rejected_before_staging() {
    let f = Fixture::new();
    let mut s = selection(&f);
    let reviewed = preview(&s, || false).unwrap().id;
    let state = f.0.join("state");
    let external = f.0.join("external");
    fs::create_dir_all(external.join(".msfs-downscale-staging")).unwrap();
    for path in [
        ".msfs-downscale-staging/backup",
        "new/.msfs-downscale-retained/backup",
        "new/.MSFS-DOWNSCALE-RETAINED",
    ] {
        s.output = external.join(path);
        let error = preview(&s, || false).err().unwrap();
        assert!(error.to_string().contains("private workspace"), "{error}");
        let error = apply_with_state(&s, &reviewed, || false, |_| {}, &state, platform::available)
            .unwrap_err();
        assert!(error.to_string().contains("private workspace"), "{error}");
        assert!(!state.exists() && !s.output.exists() && !external.join("new").exists());
    }
}

#[test]
fn live_publication_checks_the_destination_leaf_before_rename() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let id = preview(&s, || false).unwrap().id;
    let intent = state.join(format!("{id}.publishing"));
    let marker = s.output.join("BACKUP-COMPLETE");
    let error = apply_with_state(
        &s,
        &id,
        || {
            if intent.is_file() && !s.output.exists() {
                fs::create_dir(&s.output).unwrap();
                fs::write(&marker, b"existing backup").unwrap();
            }
            false
        },
        |_| {},
        &state,
        platform::available,
    )
    .unwrap_err();
    assert!(error.to_string().contains("retained backup"), "{error}");
    assert_eq!(fs::read(marker).unwrap(), b"existing backup");
    assert!(
        recorded_workspace(&intent)
            .join("package/BACKUP-COMPLETE")
            .is_file()
    );
    assert!(!intent.with_extension("json").exists());
}

#[test]
fn verified_pending_backup_with_a_private_destination_can_be_archived() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let intent = interrupt_before_backup_rename(&s, &state);
    let workspace = recorded_workspace(&intent);
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(&intent).unwrap()).unwrap();
    let destination = Path::new(record["destination"]["path"].as_str().unwrap())
        .with_file_name(".msfs-downscale-retained");
    record["destination"]["path"] = serde_json::json!(destination);
    let bytes = serde_json::to_vec(&record).unwrap();
    fs::write(&intent, &bytes).unwrap();
    let backup = workspace.join("package");
    let original = fs::read(s.source.join("panel.ktx2")).unwrap();
    let staged_file = workspace.join("textures/aircraft/panel.ktx2");
    let staged = fs::read(&staged_file).unwrap();

    let error = restore_with_state(&s.source, || false, &state).unwrap_err();
    assert!(error.to_string().contains("private workspace"), "{error}");
    let archive =
        |confirmed: Option<&str>| retire::retirement(&s.source, &state, confirmed, &|| Ok(()));
    let review = archive(None).unwrap();
    assert!(review.summary.contains("private workspace"));
    assert_eq!(fs::read(&intent).unwrap(), bytes);
    assert!(!destination.exists());

    // An older version may have completed the rename before advancing the record.
    fs::rename(&backup, &destination).unwrap();
    assert!(archive(Some(&review.id)).is_err());
    fs::rename(&destination, &backup).unwrap();
    archive(Some(&review.id)).unwrap();
    assert_eq!(
        fs::read(state.join(format!("{}.archived-preparation", review.id))).unwrap(),
        bytes
    );
    assert!(!intent.exists() && !destination.exists());
    assert_eq!(fs::read(staged_file).unwrap(), staged);
    assert_eq!(
        fs::read(backup.join("originals/aircraft/panel.ktx2")).unwrap(),
        original
    );
    assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), original);
}

#[test]
fn newly_protected_backup_parent_is_untouched_by_single_package_apply() {
    let f = Fixture::new();
    let mut s = selection(&f);
    let state = f.0.join("state");
    let parent = f.0.join("retained");
    fs::create_dir(&parent).unwrap();
    s.output = parent.join("second-backup");
    let id = preview(&s, || false).unwrap().id;
    fs::write(parent.join("BACKUP-COMPLETE"), BACKUP_COMPLETE).unwrap();
    let error =
        apply_with_state(&s, &id, || false, |_| {}, &state, platform::available).unwrap_err();
    assert!(error.to_string().contains("retained backup"), "{error}");
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    assert!(!state.exists());
}

#[test]
fn publication_checks_live_paths_at_each_phase_and_again_on_recovery() {
    for boundary in ["before-intent", "work", "child", "state", "after-rename"] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let work = s.output.with_file_name(".msfs-downscale-staging");
        let original = fs::read(s.source.join("panel.ktx2")).unwrap();
        let id = preview(&s, || false).unwrap().id;
        let preparing = state.join(format!("{id}.preparing"));
        let intent = preparing.with_extension("publishing");
        let marker = std::cell::OnceCell::new();
        let inject = |dir: PathBuf| {
            let path = dir.join("BACKUP-COMPLETE");
            fs::write(&path, b"preserve").unwrap();
            marker.set(path).unwrap();
        };
        let result = apply_with_state(
            &s,
            &id,
            || {
                if marker.get().is_none() && intent.is_file() {
                    match boundary {
                        "child" => inject(recorded_workspace(&intent)),
                        "work" => inject(work.clone()),
                        "state" => inject(state.clone()),
                        "after-rename" if s.output.exists() => inject(state.clone()),
                        _ => (),
                    }
                }
                false
            },
            |phase| {
                if boundary == "before-intent" && phase.starts_with("Staging and validating") {
                    inject(state.clone());
                }
            },
            &state,
            platform::available,
        );
        assert!(
            result.unwrap_err().to_string().contains("retained backup"),
            "{boundary}"
        );
        let path = if boundary == "before-intent" {
            preparing
        } else {
            intent
        };
        assert!(!path.with_extension("published").exists());
        assert!(!path.with_extension("json").exists());
        let record = fs::read(&path).unwrap();
        let child = recorded_workspace(&path);
        let marker = marker.into_inner().unwrap();
        let arrived = boundary == "after-rename";
        assert_eq!(s.output.exists(), arrived);
        if !arrived {
            assert_eq!(
                fs::read(child.join("package/originals/aircraft/panel.ktx2")).unwrap(),
                original
            );
        }
        if boundary != "before-intent" {
            fs::remove_file(&marker).unwrap();
        }
        // Even when state is initially unmarked and recovery has the lock,
        // a marker appearing during verification must stop the pending rename.
        let error = restore_with_state(
            &s.source,
            || {
                if !marker.exists() {
                    fs::write(&marker, b"preserve").unwrap();
                }
                false
            },
            &state,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("retained backup"),
            "{boundary}: {error}"
        );
        assert_eq!(s.output.exists(), arrived);
        assert!(child.join("textures/aircraft/panel.ktx2").is_file());
        assert_eq!(fs::read(&path).unwrap(), record);
        assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), original);
        if boundary == "child" {
            let archive = |id: Option<&str>| retire::retirement(&s.source, &state, id, &|| Ok(()));
            let staged = child.join("textures/aircraft/panel.ktx2");
            let reduced = fs::read(&staged).unwrap();
            let review = archive(None).unwrap();
            assert!(review.summary.contains("retained backup"));
            archive(Some(&review.id)).unwrap();
            let archived = state.join(format!("{}.archived-preparation", review.id));
            assert_eq!(fs::read(archived).unwrap(), record);
            assert!(!path.exists() && !s.output.exists());
            assert_eq!(fs::read(marker).unwrap(), b"preserve");
            assert_eq!(fs::read(staged).unwrap(), reduced);
            assert_eq!(
                fs::read(child.join("package/originals/aircraft/panel.ktx2")).unwrap(),
                original
            );
            continue;
        }
        fs::remove_file(marker).unwrap();
        assert!(matches!(
            restore_with_state(&s.source, || false, &state).unwrap(),
            RestoreOutcome::CleanedPreparation
        ));
        assert_eq!(s.output.exists(), boundary != "before-intent");
        assert!(!child.exists() && !path.exists());
    }
}

#[test]
fn cleanup_checks_all_owned_trees_before_deleting_from_either() {
    for (phase, nested) in [
        ("Staging and validating", "textures/BACKUP-COMPLETE"),
        (
            "Staging and validating",
            "textures/nested/deep/BACKUP-COMPLETE",
        ),
        (
            "Staging and validating",
            "textures/nested/originals/saved/layout.json",
        ),
        (
            "Staging and validating",
            "package/originals/aircraft/BACKUP-COMPLETE",
        ),
        (
            "Verifying all full-folder backups",
            "textures/nested/BACKUP-COMPLETE",
        ),
    ] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let id = preview(&s, || false).unwrap().id;
        let path = state.join(format!("{id}.preparing"));
        let cancelled = Cell::new(false);
        let error = apply_with_state(
            &s,
            &id,
            || cancelled.get(),
            |progress| {
                if progress.starts_with(phase) {
                    let workspace = recorded_workspace(&path);
                    fs::write(workspace.join("textures/sibling"), b"keep").unwrap();
                    let marker = workspace.join(nested);
                    fs::create_dir_all(marker.parent().unwrap()).unwrap();
                    fs::write(marker, b"preserve").unwrap();
                    cancelled.set(true);
                }
            },
            &state,
            platform::available,
        )
        .unwrap_err();
        assert!(error.to_string().contains("retained backup"), "{error}");
        let record = fs::read(&path).unwrap();
        let workspace = recorded_workspace(&path);
        let marker = workspace.join(nested);
        assert!(restore_with_state(&s.source, || false, &state).is_err());
        assert_eq!(fs::read(&path).unwrap(), record);
        assert_eq!(fs::read(&marker).unwrap(), b"preserve");
        assert_eq!(
            fs::read(workspace.join("textures/sibling")).unwrap(),
            b"keep"
        );
        assert_eq!(
            fs::read(workspace.join("package/originals/aircraft/unlisted/note")).unwrap(),
            b"keep this"
        );
        assert_eq!(
            workspace.join("package/BACKUP-COMPLETE").is_file(),
            phase.starts_with("Staging")
        );
        fs::remove_file(marker).unwrap();
        assert!(matches!(
            restore_with_state(&s.source, || false, &state).unwrap(),
            RestoreOutcome::CleanedPreparation
        ));
        assert!(!workspace.exists() && !path.exists() && !s.output.exists());
    }
}

#[test]
fn single_apply_rechecks_state_before_lock_activation_and_installed_swap() {
    for boundary in ["lock", "activation", "active", "swap"] {
        let f = Fixture::new();
        let s = selection(&f);
        let id = preview(&s, || false).unwrap().id;
        let state_parent = f.0.join("records");
        fs::create_dir(&state_parent).unwrap();
        let state = state_parent.join("state");
        let marker = state_parent.join("BACKUP-COMPLETE");
        let mark = || fs::write(&marker, b"preserve").unwrap();
        if boundary == "lock" {
            mark();
        }
        let saved = ["other.ktx2", "panel.ktx2", "layout.json"].map(|p| {
            let path = s.source.join(p);
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        });
        let error = apply_with_state(
            &s,
            &id,
            || {
                if boundary == "swap"
                    && !marker.exists()
                    && pending_swap(&state).is_some_and(|p| p["preparing"] == false)
                {
                    mark();
                }
                false
            },
            |phase| {
                if (boundary == "activation" && phase.starts_with("Preflight passed"))
                    || (boundary == "active" && phase.starts_with("Applying verified"))
                {
                    mark();
                }
            },
            &state,
            platform::available,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("retained backup"),
            "{boundary}: {error}"
        );
        assert_eq!(fs::read(&marker).unwrap(), b"preserve");
        for (file, bytes) in saved {
            assert_eq!(fs::read(file).unwrap(), bytes);
        }
        let active = matches!(boundary, "active" | "swap");
        assert_eq!(state.join(format!("{id}.json")).is_file(), active);
        if boundary == "lock" {
            assert!(!state.exists());
        } else {
            assert!(restore_with_state(&s.source, || false, &state).is_err());
        }
        fs::remove_file(marker).unwrap();
        if boundary == "lock" {
            apply_with_state(&s, &id, || false, |_| {}, &state, platform::available).unwrap();
        }
        let outcome = restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(
            matches!(outcome, RestoreOutcome::CleanedPreparation),
            boundary == "activation"
        );
        assert!(!state.join(format!("{id}.published")).exists());
        assert!(pending_swap(&state).is_none());
    }
}

#[test]
fn replacement_stages_and_verifies_a_generated_chain_without_editing_its_sidecar() {
    let f = Fixture::new();
    let sidecar = br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#;
    let s = Selection {
        source: f.package(
            "aircraft",
            &[
                (
                    "panel.dds",
                    &crate::synthetic_dds::texture(b"BC5S", 1536, 16, 2),
                ),
                ("panel.dds.json", sidecar),
            ],
        ),
        output: f.0.join("backup"),
        cap: 1024,
    };
    let state = f.0.join("state");
    let (roots, _) = paths(&s, &state).unwrap();
    let mut reviewed = review(&roots, &s.output, s.cap, &|| Ok(()), |_, _, _| {}).unwrap();
    assert!(
        reviewed
            .preview
            .rows
            .iter()
            .any(|r| r.contains("generate smaller levels"))
    );
    assert!(reviewed.preview.converter_bytes > 0);
    let output = cap_tempfile::tempdir(cap_tempfile::ambient_authority()).unwrap();
    let converter = Converter::Fake(|dir, surface| {
        let mut out = dir.create("source_resized.dds")?;
        surface.write_header(&mut out)?;
        for bytes in surface.lengths()? {
            out.write_all(&vec![0x5a; bytes as usize])?;
        }
        Ok(())
    });
    let package = reviewed.transaction.packages.get_mut("aircraft").unwrap();
    stage_package(
        &roots[0],
        (&reviewed.plan, &reviewed.inventory),
        &output,
        Some(&converter),
        &|| Ok(()),
        package,
        |_| {},
    )
    .unwrap();
    let staged = output.read("panel.dds").unwrap();
    let source = fs::read(s.source.join("panel.dds")).unwrap();
    let top_bytes = 768 / 4 * 2 * 16;
    assert_eq!(staged[28], 10);
    assert_eq!(
        &staged[128..128 + top_bytes],
        &source[source.len() - top_bytes..]
    );
    assert_eq!(staged.last(), Some(&0x5a));
    assert!(package.writes.contains_key("panel.dds"));
    assert!(!package.writes.contains_key("panel.dds.json"));
    assert_eq!(fs::read(s.source.join("panel.dds.json")).unwrap(), sidecar);
    #[cfg(all(windows, feature = "bundled-texconv"))]
    {
        let preview = preview(&s, || false).unwrap();
        assert!(preview.blockers.is_empty(), "{:?}", preview.blockers);
        apply_with_state(
            &s,
            &preview.id,
            || false,
            |_| {},
            &state,
            platform::available,
        )
        .unwrap();
        let installed = fs::read(s.source.join("panel.dds")).unwrap();
        assert_eq!(&installed[..128 + top_bytes], &staged[..128 + top_bytes]);
        assert_eq!(installed.len(), staged.len());
        assert_eq!(fs::read(s.source.join("panel.dds.json")).unwrap(), sidecar);
        restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(fs::read(s.source.join("panel.dds")).unwrap(), source);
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
    let layout_alias = f.0.join("original-layout-alias");
    fs::hard_link(&layout, &layout_alias).unwrap();
    restore_with_state(&s.source, || false, &state).unwrap();
    assert_eq!(read(&other), original);
    assert_eq!(read(&layout), before_layout);
    assert_eq!(
        files::file_identity(&File::open(&layout).unwrap()).unwrap(),
        files::file_identity(&File::open(&layout_alias).unwrap()).unwrap()
    );
    fs::remove_file(layout_alias).unwrap();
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

#[cfg(target_os = "linux")]
#[test]
fn replacement_checks_the_file_type_before_opening_for_data() {
    let f = Fixture::new();
    let s = selection(&f);
    let root = Root::open(&s.source, false).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(s.source.join("socket")).unwrap();
    let err = regular(&root.dir, "socket").unwrap_err();
    assert_eq!(
        err.to_string(),
        "socket: source entry is not a regular file"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn write_preflight_rejects_reselected_package_folders() {
    let f = Fixture::new();
    let s = selection(&f);
    let root = Root::open(&s.source, false).unwrap();
    fs::rename(&s.source, f.0.join("original")).unwrap();
    fs::create_dir(&s.source).unwrap();
    let roots = std::slice::from_ref(&root);
    let err = guard_overlay(roots, std::slice::from_ref(&s.output), false, None).unwrap_err();
    assert!(err.to_string().contains("root directory changed"), "{err}");
    assert!(
        prepare_writable_roots(
            roots,
            &s.output,
            &f.0.join("work"),
            &f.0.join("state"),
            None
        )
        .is_err()
    );
    assert!(swap::retention(&root).is_err());
    assert!(!swap::retention_path(&s.source).exists());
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
    let ordinary = f.0.join("other-work");
    let writes = [ordinary.clone(), ordinary.join("subdir")];
    let roots = inventory::source_roots(&s.sources().unwrap()).unwrap();
    for packages in [&[][..], roots.as_slice()] {
        assert!(protect_backups(&dir.dir, &writes, packages).is_err());
    }
    #[cfg(unix)]
    let alias = {
        let alias = f.0.join("alias");
        std::os::unix::fs::symlink(&copy, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let alias = copy;
    for leaf in ["output", ".msfs-downscale-staging"] {
        assert!(protect_backups(&dir.dir, &[alias.join(leaf)], &[]).is_err());
        assert!(!alias.join(leaf).exists());
    }
    restore_with_state(&s.source, || false, &state).unwrap();
}

#[test]
fn published_backup_must_still_be_the_verified_tree() {
    for (phase, substitute, path) in [
        ("Checking the published backup", true, ""),
        ("Checking the published backup", false, "unlisted/note"),
        ("Preflight passed", false, "panel.ktx2"),
    ] {
        let f = Fixture::new();
        let mut s = selection(&f);
        let state = f.0.join("state");
        let original = fs::read(s.source.join("panel.ktx2")).unwrap();
        let p = preview(&s, || false).unwrap();
        let changed = Cell::new(false);
        let result = apply_with_state(
            &s,
            &p.id,
            || false,
            |msg| {
                if !msg.starts_with(phase) {
                    return;
                }
                if substitute {
                    if let Err(e) = fs::rename(&s.output, f.0.join("moved")) {
                        #[cfg(windows)]
                        if matches!(e.raw_os_error(), Some(5 | 32)) {
                            return;
                        }
                        panic!("{e}");
                    }
                    fs::create_dir(&s.output).unwrap();
                } else {
                    fs::write(
                        s.output.join("originals/aircraft").join(path),
                        b"altered backup",
                    )
                    .unwrap();
                }
                changed.set(true);
            },
            &state,
            platform::available,
        );
        if changed.get() {
            assert!(result.is_err());
            for path in ["panel.ktx2", "other.ktx2"] {
                assert_eq!(fs::read(s.source.join(path)).unwrap(), original);
            }
            assert!(!state.join(format!("{}.json", p.id)).exists());
            assert!(pending_swap(&state).is_none());
            assert!(s.output.exists());
            s.output = f.0.join("fresh-backup");
            let fresh = preview(&s, || false).unwrap();
            apply_with_state(&s, &fresh.id, || false, |_| {}, &state, platform::available).unwrap();
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn backup_edits_after_the_first_swap_are_not_reported_as_success() {
    for path in ["panel.ktx2", "unlisted/note"] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let panel = s.source.join("panel.ktx2");
        let first = s.source.join("other.ktx2");
        let original = fs::read(&panel).unwrap();
        let edited = s.output.join("originals/aircraft").join(path);
        let saved = fs::read(s.source.join(path)).unwrap();
        let changed = Cell::new(false);
        let inject = || {
            if !changed.get() && fs::metadata(&first).unwrap().len() != original.len() as u64 {
                fs::write(&edited, b"corrupt").unwrap();
                changed.set(true);
            }
            false
        };
        let p = preview(&s, || false).unwrap();
        let error =
            apply_with_state(&s, &p.id, inject, |_| {}, &state, platform::available).unwrap_err();
        assert!(changed.get() && error.to_string().contains(path), "{error}");
        assert!(state.join(format!("{}.json", p.id)).is_file());
        assert_eq!(fs::read(&panel).unwrap() == original, path == "panel.ktx2");
        fs::write(edited, saved).unwrap();
        restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(fs::read(&first).unwrap(), original);
        assert_eq!(fs::read(&panel).unwrap(), original);
    }
}

#[test]
fn hard_links_block_preview_and_all_target_preflight_in_both_directions() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    let alias = s.source.join("unlisted/alias");
    let panel = s.source.join("panel.ktx2");
    let earlier = s.source.join("other.ktx2");
    let original = fs::read(&earlier).unwrap();
    for path in [&panel, &s.source.join("layout.json")] {
        fs::hard_link(path, &alias).unwrap();
        let e = preview(&s, || false).err().unwrap().to_string();
        assert!(
            e.contains(path.file_name().unwrap().to_str().unwrap()) && e.contains("hard link"),
            "{e}"
        );
        fs::remove_file(&alias).unwrap();
    }
    let apply = || {
        apply_with_state(
            &s,
            &p.id,
            || false,
            |phase| {
                if phase.starts_with("Checking the published backup") {
                    fs::hard_link(&panel, &alias).unwrap();
                }
            },
            &state,
            platform::available,
        )
    };
    assert!(apply().unwrap_err().to_string().contains("hard link"));
    let same_inode = || {
        assert_eq!(
            files::file_identity(&File::open(&panel).unwrap()).unwrap(),
            files::file_identity(&File::open(&alias).unwrap()).unwrap()
        )
    };
    same_inode();
    assert_eq!(fs::read(&earlier).unwrap(), original);
    assert_eq!(fs::read(&alias).unwrap(), original);
    fs::remove_file(&alias).unwrap();
    let fresh = Selection {
        source: s.source.clone(),
        output: f.0.join("new"),
        cap: s.cap,
    };
    let p = preview(&fresh, || false).unwrap();
    apply_with_state(&fresh, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    let reduced = fs::read(&earlier).unwrap();
    fs::hard_link(&panel, &alias).unwrap();
    assert!(
        restore_with_state(&s.source, || false, &state)
            .unwrap_err()
            .to_string()
            .contains("hard link")
    );
    same_inode();
    assert_eq!(fs::read(&alias).unwrap(), reduced);
    assert_eq!(fs::read(earlier).unwrap(), reduced);
}

#[test]
fn listed_manifest_total_uses_exact_serialized_size() {
    for field in [json!("0000000000"), json!(0)] {
        let f = Fixture::new();
        let bytes = texture(133, 4096, 8, 2, &[]);
        let source = f.package("aircraft", &[("p.ktx2", &bytes)]);
        let s = Selection {
            source,
            output: f.0.join("backup"),
            cap: 2048,
        };
        let manifest = s.source.join("manifest.json");
        let mut value = json!({"package_version":"1","total_package_size":field});
        loop {
            let size = value.to_string().len() + bytes.len();
            let total = if field.is_string() {
                json!(format!("{size:010}"))
            } else {
                json!(size)
            };
            if value["total_package_size"] == total {
                break;
            }
            value["total_package_size"] = total;
        }
        let original = value.to_string();
        fs::write(&manifest, &original).unwrap();
        crate::synthetic_package::layout(
            &s.source,
            &[
                ("manifest.json", original.len() as u64),
                ("p.ktx2", bytes.len() as u64),
            ],
        );
        let layout = s.source.join("layout.json");
        let old_layout = fs::read(&layout).unwrap();
        let p = preview(&s, || false).unwrap();
        let state = f.0.join("state");
        apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
        let new_manifest = fs::read(&manifest).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&new_manifest).unwrap();
        let layout_doc: serde_json::Value =
            serde_json::from_slice(&fs::read(&layout).unwrap()).unwrap();
        let rows = layout_doc["content"].as_array().unwrap();
        assert_eq!(rows[0]["size"], new_manifest.len());
        let total: u64 = rows.iter().map(|r| r["size"].as_u64().unwrap()).sum();
        if field.is_string() {
            assert_eq!(total, 4314);
            assert_eq!(doc["total_package_size"], format!("{total:010}"));
        } else {
            assert!(total < 10000 && value["total_package_size"].as_u64().unwrap() >= 10000);
            assert_eq!(doc["total_package_size"], total);
        }
        restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(fs::read(manifest).unwrap(), original.as_bytes());
        assert_eq!(fs::read(layout).unwrap(), old_layout);
    }
}

#[test]
fn legacy_preparation_protects_siblings_even_without_the_base_package() {
    let f = Fixture::new();
    let common = f.package(
        "fnx-aircraft-a32x-common",
        &[("panel.ktx2", &texture(133, 4096, 8, 2, &[]))],
    );
    let base = f.package("fnx-aircraft-320", &[("note.txt", b"unchanged")]);
    for (root, title) in [(&base, "Fenix A320"), (&common, "Fenix A32X Common")] {
        fs::write(root.join("manifest.json"), json!({
            "title": title, "creator": "Fenix Simulations", "content_type": "AIRCRAFT", "package_version": "1"
        }).to_string()).unwrap();
    }
    let selection = Selection {
        source: common.clone(),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let state = f.0.join("state");
    let intent = interrupt_before_backup_rename(&selection, &state);
    let workspace = recorded_workspace(&intent);
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(&intent).unwrap()).unwrap();
    // Older common-only preparations recorded just the selected source.
    record["sources"] = json!([fs::canonicalize(&common).unwrap()]);
    let safe_destination = record["destination"].clone();
    let expansion = f.package("fnx-aircraft-319-321", &[("keep.txt", b"untouched")]);
    let sibling = Root::open(&expansion, false).unwrap();
    let destination = sibling.existing.join("backup");
    record["destination"]["path"] = json!(destination);
    record["destination"]["parent_id"] = identity(&sibling.dir).unwrap().into();
    fs::write(&intent, record.to_string()).unwrap();
    for complete in [true, false] {
        if !complete {
            fs::rename(&base, f.0.join("uninstalled")).unwrap();
        }
        let err = restore_with_state(&common, || false, &state).err().unwrap();
        assert!(err.to_string().contains("overlap"), "{err}");
        assert!(!destination.exists() && intent.exists() && workspace.exists());
        assert_eq!(fs::read(expansion.join("keep.txt")).unwrap(), b"untouched");
    }
    let review = retire::retirement(&common, &state, None, &|| Ok(())).unwrap();
    assert!(review.summary.contains("overlap"), "{}", review.summary);
    let staged = workspace.join("package/originals/fnx-aircraft-a32x-common/panel.ktx2");
    let original = fs::read(&staged).unwrap();
    let pending = fs::read(&intent).unwrap();
    retire::retirement(&common, &state, Some(&review.id), &|| Ok(())).unwrap();
    let archived = state.join(format!("{}.archived-preparation", review.id));
    assert_eq!(fs::read(archived).unwrap(), pending);
    assert!(!intent.exists() && !destination.exists());
    assert_eq!(fs::read(staged).unwrap(), original);
    assert_eq!(fs::read(expansion.join("keep.txt")).unwrap(), b"untouched");

    // Exercise a separate pending cleanup with the same staged files.
    record["destination"] = safe_destination;
    let staging = workspace.parent().unwrap();
    let nested = sibling.existing.join("old-staging");
    let preparing = intent.with_extension("preparing");
    fs::rename(staging, &nested).unwrap();
    record["parent"] = json!(nested);
    fs::write(&preparing, record.to_string()).unwrap();
    let err = restore_with_state(&common, || false, &state).err().unwrap();
    assert!(err.to_string().contains("overlap"), "{err}");
    assert!(
        preparing.exists()
            && recorded_workspace(&preparing)
                .join("package/originals")
                .is_dir()
    );
    fs::rename(nested, staging).unwrap();
    fs::rename(preparing, &intent).unwrap();
    record["parent"] = json!(staging);
    fs::write(&intent, record.to_string()).unwrap();
    assert!(matches!(
        restore_with_state(&common, || false, &state).unwrap(),
        RestoreOutcome::CleanedPreparation
    ));
    assert!(selection.output.join("BACKUP-COMPLETE").is_file());
    assert!(!workspace.exists() && !intent.exists());
}

#[test]
fn common_only_backup_can_still_be_restored_without_the_a320() {
    let f = Fixture::new();
    let texture = texture(133, 4096, 8, 2, &[]);
    let base = f.package("fnx-aircraft-320", &[("note.txt", b"unchanged")]);
    let common = f.package("fnx-aircraft-a32x-common", &[("panel.ktx2", &texture)]);
    for (path, title) in [(&base, "Fenix A320"), (&common, "Fenix A32X Common")] {
        fs::write(path.join("manifest.json"), json!({
            "title": title, "creator": "Fenix Simulations", "content_type": "AIRCRAFT", "package_version": "1"
        }).to_string()).unwrap();
    }
    let selection = Selection {
        source: common.clone(),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let state = f.0.join("state");
    let plan = preview(&selection, || false).unwrap();
    apply_with_state(
        &selection,
        &plan.id,
        || false,
        |_| {},
        &state,
        platform::available,
    )
    .unwrap();
    fs::rename(base, f.0.join("removed")).unwrap();
    assert!(preview(&selection, || false).is_err());
    restore_with_state(&common, || false, &state).unwrap();
    assert_eq!(fs::read(common.join("panel.ktx2")).unwrap(), texture);
}

#[test]
fn retire_only_a_confirmed_uninstalled_optional_member() {
    let f = Fixture::new();
    let bytes = texture(133, 4096, 8, 2, &[]);
    let [base,common,expansion]=[("fnx-aircraft-320","Fenix A320"),("fnx-aircraft-a32x-common","Fenix A32X Common"),("fnx-aircraft-319-321","Fenix A319 A321")].map(|(id,title)|{
        let path=f.package(id,&[("panel.ktx2",&bytes)]);
        fs::write(path.join("manifest.json"),json!({"title":title,"creator":"Fenix Simulations","content_type":"AIRCRAFT","package_version":"1"}).to_string()).unwrap();
        path
    });
    let s = Selection {
        source: base.clone(),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    let removed = f.0.join("removed");
    fs::rename(&expansion, &removed).unwrap();
    let review = |source: &Path, confirm: Option<&str>| {
        retire::retirement(source, &state, confirm, &|| Ok(()))
    };
    assert!(review(&common, None).is_ok());
    let r = review(&base, None).unwrap();
    fs::rename(&removed, &expansion).unwrap();
    assert!(review(&base, Some(&r.id)).is_err());
    fs::rename(&expansion, &removed).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(f.0.join("offline"), &expansion).unwrap();
        assert!(review(&base, None).is_err());
        fs::remove_file(&expansion).unwrap();
    }
    let r = review(&base, None).unwrap();
    review(&base, Some(&r.id)).unwrap();
    restore_with_state(&common, || false, &state).unwrap();
    for dir in [base, common] {
        assert_eq!(fs::read(dir.join("panel.ktx2")).unwrap(), bytes);
    }
    assert_eq!(
        fs::read(s.output.join("originals/fnx-aircraft-319-321/panel.ktx2")).unwrap(),
        bytes
    );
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
                && intent["preparing"] == false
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
        let retained = scratch_path(&s.source, &intent);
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

fn scratch_path(source: &Path, intent: &serde_json::Value) -> PathBuf {
    let target = source.join(intent["installed_path"].as_str().unwrap());
    let parent = target.parent().unwrap().to_owned();
    #[cfg(target_os = "linux")]
    let parent = if intent["external"] == true {
        swap::retention_path(source)
    } else {
        parent
    };
    parent.join(intent["scratch"].as_str().unwrap())
}

#[test]
fn hard_link_at_the_swap_boundary_stops_later_targets() {
    for after_exchange in [false, true] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let p = preview(&s, || false).unwrap();
        let target = s.source.join("other.ktx2");
        let original = fs::read(&target).unwrap();
        let alias = f.0.join("late-link");
        let inject = || {
            if !alias.exists()
                && let Some(intent) = pending_swap(&state)
                && intent["preparing"] == false
                && (fs::read(&target).unwrap() != original) == after_exchange
            {
                let path = if after_exchange {
                    scratch_path(&s.source, &intent).join(if cfg!(windows) {
                        "displaced"
                    } else {
                        "replacement"
                    })
                } else {
                    target.clone()
                };
                fs::hard_link(path, &alias).unwrap();
            }
            false
        };
        let err =
            apply_with_state(&s, &p.id, inject, |_| {}, &state, platform::available).unwrap_err();
        assert!(err.to_string().contains("hard link"), "{err}");
        assert_eq!(fs::read(&alias).unwrap(), original);
        assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), original);
        assert_eq!(fs::read(&target).unwrap() != original, after_exchange);
        if after_exchange {
            assert!(err.to_string().contains("retained files"));
            assert!(restore_with_state(&s.source, || false, &state).is_err());
        }
        fs::remove_file(alias).unwrap();
        restore_with_state(&s.source, || false, &state).unwrap();
        assert_eq!(fs::read(target).unwrap(), original);
    }
}

#[test]
fn positional_layout_fails_read_only_preview() {
    let f = Fixture::new();
    let s = selection(&f);
    for bad in [
        json!([[{"path":"panel.ktx2","size":1}]]),
        json!({"content":[["panel.ktx2",1]]}),
    ] {
        fs::write(s.source.join("layout.json"), bad.to_string()).unwrap();
        let err = preview(&s, || false).err().unwrap();
        assert!(err.to_string().contains("layout.json"), "{err}");
        assert!(!s.output.exists());
        assert!(!s.output.with_file_name(".msfs-downscale-staging").exists());
    }
}

#[test]
fn retirement_is_bound_to_the_reviewed_reinstall_and_preserves_backup() {
    let f = Fixture::new();
    let mut s = selection(&f);
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
    let snapshot =
        |path: &Path| tree(&Root::open(path, false).unwrap().dir, None, &|| Ok(())).unwrap();
    let backup = snapshot(&s.output);
    fs::write(s.source.join("panel.ktx2"), b"ordinary update").unwrap();
    let review = |confirmation: Option<&str>| {
        retire::retirement(&s.source, &state, confirmation, &|| Ok(()))
    };
    assert!(review(None).is_err());
    fs::rename(&s.source, f.0.join("old")).unwrap();
    selection(&f);
    assert!(restore_with_state(&s.source, || false, &state).is_err());
    let first = review(None).unwrap();
    fs::rename(&s.source, f.0.join("second-old")).unwrap();
    selection(&f);
    assert!(review(Some(&first.id)).is_err());
    let current = snapshot(&s.source);
    let r = review(None).unwrap();
    assert!(
        r.summary.contains("aircraft")
            && r.summary
                .contains(fs::canonicalize(&s.output).unwrap().to_str().unwrap()),
        "{}",
        r.summary
    );
    assert!(retire::retirement(&s.source, &state, Some(&r.id), &checked(&|| true)).is_err());
    review(Some(&r.id)).unwrap();
    assert!(state.join(format!("{}.retired", r.id)).is_file());
    assert_eq!(snapshot(&s.source), current);
    assert_eq!(snapshot(&s.output), backup);
    s.output = f.0.join("fresh-backup");
    let p = preview(&s, || false).unwrap();
    apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
}

#[test]
fn partial_reinstall_keeps_the_other_members_interrupted_swap_restorable() {
    let f = Fixture::new();
    let bytes = texture(133, 4096, 8, 2, &[]);
    let make = |id: &str| {
        let path = f.package(id, &[("panel.ktx2", &bytes)]);
        let title = if id == "fnx-aircraft-320" {
            "Fenix A320"
        } else {
            "Fenix A32X Common"
        };
        fs::write(path.join("manifest.json"),json!({"title":title,"creator":"Fenix Simulations","content_type":"AIRCRAFT","package_version":"1"}).to_string()).unwrap();
        path
    };
    let a320 = make("fnx-aircraft-320");
    let common = make("fnx-aircraft-a32x-common");
    let s = Selection {
        source: a320.clone(),
        output: f.0.join("backup"),
        cap: 2048,
    };
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    let panel = a320.join("panel.ktx2");
    assert!(
        apply_with_state(
            &s,
            &p.id,
            || fs::read(&panel).unwrap() != bytes,
            |_| {},
            &state,
            platform::available
        )
        .is_err()
    );
    let pending = pending_swap(&state).unwrap();
    fs::rename(common, f.0.join("old-common")).unwrap();
    make("fnx-aircraft-a32x-common");
    let r = retire::retirement(&a320, &state, None, &|| Ok(())).unwrap();
    assert!(r.summary.contains("fnx-aircraft-320: keep active"));
    retire::retirement(&a320, &state, Some(&r.id), &|| Ok(())).unwrap();
    assert_eq!(pending_swap(&state).unwrap(), pending);
    restore_with_state(&a320, || false, &state).unwrap();
    assert_eq!(fs::read(panel).unwrap(), bytes);
}

#[cfg(target_os = "linux")]
#[test]
fn late_writes_to_displaced_inodes_remain_named_after_apply_and_restore() {
    let f = Fixture::new();
    let s = selection(&f);
    let state = f.0.join("state");
    let p = preview(&s, || false).unwrap();
    let retained = swap::retention_path(&s.source);
    assert!(
        p.retention
            .iter()
            .any(|r| r.contains(retained.to_str().unwrap()))
    );
    let path = s.source.join("panel.ktx2");
    let original = fs::read(&path).unwrap();
    for restoring in [false, true] {
        let mut writer = File::options().append(true).open(&path).unwrap();
        if restoring {
            restore_with_state(&s.source, || false, &state).unwrap();
        } else {
            apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
        }
        writer.write_all(b"late update").unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        let intent = fs::read_dir(&retained)
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                if p.extension()? != "json" {
                    return None;
                }
                let v: serde_json::Value = serde_json::from_slice(&fs::read(p).unwrap()).unwrap();
                (v["installed_path"] == "panel.ktx2" && v["restoring"] == restoring).then_some(v)
            })
            .next()
            .unwrap();
        assert!(
            fs::read(scratch_path(&s.source, &intent).join("replacement"))
                .unwrap()
                .ends_with(b"late update")
        );
        assert_eq!(
            fs::read(s.output.join("originals/aircraft/panel.ktx2")).unwrap(),
            original
        );
    }
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn killed_during_payload_copy_recovers_in_both_directions() {
    use std::{
        io::BufRead,
        process::{Command, Stdio},
    };
    const CHILD: &str = "MSFS_TEST_CRASH_ROOT";
    if let Some(path) = std::env::var_os(CHILD) {
        let root = PathBuf::from(path);
        let s = Selection {
            source: root.join("aircraft"),
            output: root.join("backup"),
            cap: 2048,
        };
        let state = root.join("state");
        let mode = std::env::var("MSFS_TEST_CRASH_PHASE").unwrap();
        let stop = || {
            println!("\nCRASH-CHECKPOINT");
            io::stdout().flush().unwrap();
            let mut line = String::new();
            io::stdin().read_line(&mut line).unwrap();
            panic!("expected parent to kill child");
        };
        let original_len = fs::metadata(s.source.join("panel.ktx2")).unwrap().len();
        let interrupt = || {
            let staging = s.output.with_file_name(".msfs-downscale-staging");
            if matches!(
                mode.as_str(),
                "before-rename" | "after-rename" | "legacy-before" | "damaged-before"
            ) && state.read_dir().is_ok_and(|mut entries| {
                entries.any(|e| {
                    e.unwrap()
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "publishing")
                })
            }) && s.output.exists() == (mode == "after-rename")
            {
                stop();
            }
            let staged_before_publication = mode == "stage"
                && !s.output.exists()
                && fs::read_dir(staging).is_ok_and(|mut dirs| {
                    dirs.any(|d| {
                        d.unwrap()
                            .path()
                            .join("textures/aircraft/panel.ktx2")
                            .is_file()
                    })
                });
            let copying = pending_swap(&state).is_some_and(|intent| {
                intent["preparing"] == true
                    && File::open(scratch_path(&s.source, &intent).join("replacement"))
                        .is_ok_and(|f| f.metadata().unwrap().len() > 0)
            });
            if (copying && matches!(mode.as_str(), "apply" | "restore"))
                || staged_before_publication
                || (mode == "swapped"
                    && fs::metadata(s.source.join("panel.ktx2")).unwrap().len() != original_len)
            {
                stop();
            }
            false
        };
        if mode == "restore" {
            let p = preview(&s, || false).unwrap();
            apply_with_state(&s, &p.id, || false, |_| {}, &state, platform::available).unwrap();
            restore_with_state(&s.source, interrupt, &state).unwrap();
        } else {
            let p = preview(&s, || false).unwrap();
            apply_with_state(
                &s,
                &p.id,
                interrupt,
                |phase| {
                    if (matches!(mode.as_str(), "published" | "legacy" | "damaged")
                        && phase.starts_with("Checking the published backup"))
                        || (mode == "before-active" && phase.starts_with("Preflight passed"))
                        || (mode == "active" && phase.starts_with("Applying verified"))
                    {
                        stop();
                    }
                },
                &state,
                platform::available,
            )
            .unwrap();
        }
        panic!("no partial copy observed");
    }
    for mode in [
        "stage",
        "before-rename",
        "after-rename",
        "published",
        "legacy",
        "legacy-before",
        "damaged",
        "damaged-before",
        "before-active",
        "active",
        "swapped",
        "apply",
        "restore",
    ] {
        let f = Fixture::new();
        let bytes = texture(133, 4096, 512, 2, &[]);
        let s = Selection {
            source: f.package("aircraft", &[("panel.ktx2", &bytes)]),
            output: f.0.join("backup"),
            cap: 2048,
        };
        let state = f.0.join("state");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env("MSFS_TEST_CRASH_PHASE", mode);
        let original_layout = fs::read(s.source.join("layout.json")).unwrap();
        let work = s.output.with_file_name(".msfs-downscale-staging");
        fs::create_dir_all(work.join("other-operation")).unwrap();
        fs::write(work.join("other-operation/note"), b"keep").unwrap();
        let mut child = command
            .args([
                "--exact",
                "build::replacement::tests::killed_during_payload_copy_recovers_in_both_directions",
                "--nocapture",
            ])
            .env(CHILD, &f.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(
            io::BufReader::new(child.stdout.take().unwrap())
                .lines()
                .any(|l| l.unwrap().contains("CRASH-CHECKPOINT"))
        );
        child.kill().unwrap();
        child.wait().unwrap();
        if mode == "stage" {
            let owned = fs::read_dir(&work)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.join("textures").exists())
                .unwrap();
            let moved = f.0.join("moved-stage");
            fs::rename(&owned, &moved).unwrap();
            fs::create_dir(&owned).unwrap();
            fs::write(owned.join("sentinel"), b"unrelated").unwrap();
            assert!(
                restore_with_state(&s.source, || false, &state)
                    .unwrap_err()
                    .to_string()
                    .contains("replaced")
            );
            assert_eq!(fs::read(owned.join("sentinel")).unwrap(), b"unrelated");
            fs::rename(&owned, f.0.join("substitute")).unwrap();
            fs::rename(moved, &owned).unwrap();
            assert!(matches!(
                restore_with_state(&s.source, || false, &state).unwrap(),
                RestoreOutcome::CleanedPreparation
            ));
            assert!(!s.output.exists());
        } else if matches!(mode, "before-rename" | "after-rename") {
            let intent = fs::read_dir(&state)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().is_some_and(|ext| ext == "publishing"))
                .unwrap();
            let record = fs::read(&intent).unwrap();
            let mut legacy: serde_json::Value = serde_json::from_slice(&record).unwrap();
            let workspace = work.join(legacy["child"].as_str().unwrap());
            legacy["destination"]
                .as_object_mut()
                .unwrap()
                .remove("tree_sha256");
            fs::write(&intent, legacy.to_string()).unwrap();
            let recover = || restore_with_state(&s.source, || false, &state);
            assert!(
                recover()
                    .unwrap_err()
                    .to_string()
                    .contains("no backup digest")
            );
            assert!(intent.is_file());
            fs::write(&intent, &record).unwrap();
            let verified = if mode == "before-rename" {
                fs::create_dir(&s.output).unwrap();
                fs::write(s.output.join("sentinel"), b"keep").unwrap();
                let error = restore_with_state(&s.source, || false, &state)
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains("preserving")
                        && error
                            .contains(&fs::canonicalize(&s.output).unwrap().display().to_string()),
                    "{error}"
                );
                assert_eq!(fs::read(s.output.join("sentinel")).unwrap(), b"keep");
                fs::rename(&s.output, f.0.join("unrelated-destination")).unwrap();
                workspace.join("package")
            } else {
                s.output.clone()
            };
            let id = identity(&Root::open(&verified, false).unwrap().dir).unwrap();
            let texture = verified.join("originals/aircraft/panel.ktx2");
            let expect_mismatch = || {
                let error = recover().unwrap_err();
                assert!(
                    error.to_string().contains("backup contents changed"),
                    "{error}"
                );
                assert_eq!(fs::read(&intent).unwrap(), record);
                assert_eq!(s.output.exists(), mode == "after-rename");
                assert!(workspace.join("textures").is_dir());
                assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), bytes);
            };
            fs::remove_file(&texture).unwrap();
            expect_mismatch();
            let mut changed = bytes.clone();
            changed[0] ^= 1;
            fs::write(&texture, changed).unwrap();
            expect_mismatch();
            fs::write(&texture, &bytes).unwrap();
            let extra = verified.join("unrecorded-directory");
            fs::create_dir(&extra).unwrap();
            expect_mismatch();
            fs::remove_dir(extra).unwrap();
            let marker = verified.join("BACKUP-COMPLETE");
            fs::write(&marker, b"incorrect marker").unwrap();
            expect_mismatch();
            fs::write(marker, BACKUP_COMPLETE).unwrap();
            if mode == "before-rename" {
                let p = preview(&s, || false).unwrap();
                let error = apply_with_state(
                    &s,
                    &p.id,
                    || false,
                    |_| panic!("retry must stop before staging"),
                    &state,
                    platform::available,
                )
                .unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
            } else {
                let moved = f.0.join("moved-workspace");
                fs::rename(&workspace, &moved).unwrap();
                fs::create_dir(&workspace).unwrap();
                fs::write(workspace.join("sentinel"), b"unrelated").unwrap();
                assert!(recover().unwrap_err().to_string().contains("replaced"));
                assert_eq!(fs::read(workspace.join("sentinel")).unwrap(), b"unrelated");
                assert!(intent.is_file());
                fs::rename(&workspace, f.0.join("unrelated-workspace")).unwrap();
                assert!(matches!(
                    recover().unwrap(),
                    RestoreOutcome::CleanedPreparation
                ));
                assert!(moved.join("textures/aircraft/panel.ktx2").is_file());
            }
            assert!(!intent.exists());
            assert_eq!(
                identity(&Root::open(&s.output, false).unwrap().dir).unwrap(),
                id
            );
            assert_eq!(
                fs::read(s.output.join("originals/aircraft/panel.ktx2")).unwrap(),
                bytes
            );
            assert_eq!(
                fs::read(s.source.join("layout.json")).unwrap(),
                original_layout
            );
            let fresh = Selection {
                source: s.source.clone(),
                output: f.0.join("fresh"),
                cap: s.cap,
            };
            let preview = preview(&fresh, || false).unwrap();
            apply_with_state(
                &fresh,
                &preview.id,
                || false,
                |_| {},
                &state,
                platform::available,
            )
            .unwrap();
            restore_with_state(&s.source, || false, &state).unwrap();
        } else if matches!(
            mode,
            "published" | "legacy" | "legacy-before" | "damaged" | "damaged-before"
        ) {
            let phase = if mode.ends_with("-before") {
                "publishing"
            } else {
                "published"
            };
            let record = fs::read_dir(&state)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().is_some_and(|s| s == phase))
                .unwrap();
            let mut prep: serde_json::Value =
                serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
            let workspace = work.join(prep["child"].as_str().unwrap());
            let backup = if phase == "publishing" {
                workspace.join("package")
            } else {
                s.output.clone()
            };
            let backed_up = backup.join("originals/aircraft/panel.ktx2");
            let recover = || restore_with_state(&s.source, || false, &state);
            assert!(!record.with_extension("json").exists());
            if mode == "published" {
                fs::remove_file(&backed_up).unwrap();
                assert!(
                    recover()
                        .unwrap_err()
                        .to_string()
                        .contains("backup contents changed")
                );
                assert!(record.is_file() && workspace.join("textures").is_dir());
                fs::write(&backed_up, &bytes).unwrap();
                // A completed publication must never move `package` again.
                fs::rename(&s.output, workspace.join("package")).unwrap();
                assert!(recover().is_err());
                assert!(record.is_file() && !s.output.exists());
                fs::rename(workspace.join("package"), &s.output).unwrap();
                assert!(matches!(
                    recover().unwrap(),
                    RestoreOutcome::CleanedPreparation
                ));
                assert!(!record.exists());
            } else {
                let archive = |confirm: Option<&str>| {
                    retire::retirement(&s.source, &state, confirm, &|| Ok(()))
                };
                let damaged = mode.starts_with("damaged");
                let failure = if damaged {
                    assert!(archive(None).is_err());
                    assert_eq!(s.output.exists(), phase == "published");
                    fs::remove_file(&backed_up).unwrap();
                    "backup contents changed"
                } else {
                    prep["destination"]
                        .as_object_mut()
                        .unwrap()
                        .remove("tree_sha256");
                    fs::write(&record, prep.to_string()).unwrap();
                    "no backup digest"
                };
                let raw = fs::read_to_string(&record).unwrap();
                assert!(recover().unwrap_err().to_string().contains(failure));
                let review = archive(None).unwrap();
                assert!(
                    review.summary.contains("Archive only")
                        && review.summary.contains(failure)
                        && review
                            .summary
                            .contains(prep["destination"]["path"].as_str().unwrap())
                        && review
                            .summary
                            .contains(workspace.file_name().unwrap().to_str().unwrap())
                );
                let confirm = || archive(Some(&review.id));
                if damaged {
                    fs::write(&backed_up, &bytes).unwrap();
                    assert!(
                        confirm().is_err(),
                        "a repaired backup must invalidate confirmation"
                    );
                    assert_eq!(s.output.exists(), phase == "published");
                    fs::remove_file(&backed_up).unwrap();
                }
                fs::write(&record, format!("{raw}\n")).unwrap();
                assert!(confirm().is_err());
                fs::write(&record, &raw).unwrap();
                let swap = record.with_extension("json.swap");
                fs::write(&swap, b"pending").unwrap();
                assert!(confirm().is_err());
                fs::remove_file(swap).unwrap();
                let active = record.with_extension("json");
                let active_record = json!({"backup":s.output,"packages":{"aircraft":{
                    "root":fs::canonicalize(&s.source).unwrap(),"identity":identity(&Root::open(&s.source,false).unwrap().dir).unwrap(),
                    "originals":{},"writes":{}
                }}});
                fs::write(&active, active_record.to_string()).unwrap();
                assert!(confirm().is_err());
                fs::remove_file(active).unwrap();
                let archived = state.join(format!("{}.archived-preparation", review.id));
                fs::write(&archived, b"previous archive").unwrap();
                assert!(confirm().is_err());
                assert_eq!(fs::read(&archived).unwrap(), b"previous archive");
                fs::remove_file(&archived).unwrap();
                confirm().unwrap();
                assert_eq!(fs::read_to_string(&archived).unwrap(), raw);
                assert!(!record.exists());
                assert_eq!(backed_up.exists(), !damaged);
                let staged_file = workspace.join("textures/aircraft/panel.ktx2");
                let staged = fs::read(&staged_file).unwrap();
                let fresh = Selection {
                    source: s.source.clone(),
                    output: f.0.join("fresh"),
                    cap: s.cap,
                };
                let p = preview(&fresh, || false).unwrap();
                assert!(
                    apply_with_state(
                        &fresh,
                        "stale preview",
                        || false,
                        |_| {},
                        &state,
                        platform::available
                    )
                    .is_err()
                );
                apply_with_state(&fresh, &p.id, || false, |_| {}, &state, platform::available)
                    .unwrap();
                restore_with_state(&s.source, || false, &state).unwrap();
                assert_eq!(fs::read(staged_file).unwrap(), staged);
            }
            if mode.starts_with("damaged") {
                assert!(!backed_up.exists());
                assert!(backup.join("BACKUP-COMPLETE").is_file());
                assert_eq!(s.output.exists(), phase == "published");
            } else {
                assert_eq!(fs::read(&backed_up).unwrap(), bytes);
            }
        } else if mode == "before-active" || mode == "active" {
            let active = fs::read_dir(&state)
                .unwrap()
                .any(|e| e.unwrap().path().extension().is_some_and(|x| x == "json"));
            assert_eq!(active, mode == "active");
            assert!(s.output.join("BACKUP-COMPLETE").is_file());
            assert!(pending_swap(&state).is_none());
            if active {
                // Pre-existing active records have no publication phase, and an
                // interrupted operation need not have created a .swap file yet.
                let entry = fs::read_dir(&state)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p.extension().is_some_and(|x| x == "published"))
                    .unwrap();
                let mut legacy: serde_json::Value =
                    serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
                legacy.as_object_mut().unwrap().remove("destination");
                fs::write(&entry, legacy.to_string()).unwrap();
                fs::rename(&entry, entry.with_extension("preparing")).unwrap();
                let path = entry.with_extension("json");
                let mut record: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                record.as_object_mut().unwrap().remove("backup_identity");
                fs::write(path, record.to_string()).unwrap();
            }
            let result = restore_with_state(&s.source, || false, &state).unwrap();
            assert_eq!(
                matches!(result, RestoreOutcome::CleanedPreparation),
                !active
            );
        } else if mode == "swapped" {
            assert_ne!(fs::read(s.source.join("panel.ktx2")).unwrap(), bytes);
            let moved = f.0.join("relocated");
            fs::rename(&work, &moved).unwrap();
            fs::create_dir(&work).unwrap();
            fs::write(work.join("sentinel"), b"unrelated").unwrap();
            let RestoreOutcome::Restored {
                cleanup_pending: Some(warning),
                ..
            } = restore_with_state(&s.source, || false, &state).unwrap()
            else {
                panic!("expected a cleanup warning");
            };
            assert!(warning.contains(".msfs-downscale-staging"));
            assert_eq!(fs::read(work.join("sentinel")).unwrap(), b"unrelated");
            assert!(fs::read_dir(&moved).unwrap().count() > 1);
            assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), bytes);
            assert_eq!(
                fs::read(s.source.join("layout.json")).unwrap(),
                original_layout
            );
            fs::rename(&work, f.0.join("unrelated")).unwrap();
            fs::rename(&moved, &work).unwrap();
            assert!(matches!(
                restore_with_state(&s.source, || false, &state).unwrap(),
                RestoreOutcome::CleanedPreparation
            ));
        } else {
            let intent = pending_swap(&state).unwrap();
            let partial = scratch_path(&s.source, &intent);
            let len = fs::metadata(partial.join("replacement")).unwrap().len();
            assert!(len > 0 && len < bytes.len() as u64);
            restore_with_state(&s.source, || false, &state).unwrap();
            assert!(!partial.exists());
            assert!(s.output.join("BACKUP-COMPLETE").is_file());
        }
        assert_eq!(
            fs::read_dir(&work).unwrap().count(),
            if mode.starts_with("legacy") || mode.starts_with("damaged") {
                2
            } else {
                1
            }
        );
        assert_eq!(
            fs::read(work.join("other-operation/note")).unwrap(),
            b"keep"
        );
        assert_eq!(fs::read(s.source.join("panel.ktx2")).unwrap(), bytes);
        assert!(pending_swap(&state).is_none());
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

#[test]
fn preparation_cleanup_requires_the_recorded_copy_at_its_original_name() {
    for case in ["extra", "substituted", "moved", "legacy", "legacy-moved"] {
        let f = Fixture::new();
        let s = selection(&f);
        let state = f.0.join("state");
        let id = preview(&s, || false).unwrap().id;
        let record = state.join(format!("{id}.preparing"));
        let cancelled = Cell::new(false);
        let error = apply_with_state(
            &s,
            &id,
            || cancelled.get(),
            |phase| {
                if phase.starts_with("Verifying all full-folder backups") {
                    let workspace = recorded_workspace(&record);
                    fs::write(workspace.join("textures/BACKUP-COMPLETE"), b"hold").unwrap();
                    cancelled.set(true);
                }
            },
            &state,
            platform::available,
        )
        .unwrap_err();
        assert!(error.to_string().contains("retained backup"), "{error}");
        let workspace = recorded_workspace(&record);
        fs::remove_file(workspace.join("textures/BACKUP-COMPLETE")).unwrap();
        let copy = workspace.join("package/originals/aircraft");
        let saved = f.0.join("saved");
        let suspect = match case {
            "extra" => copy.with_file_name("different-aircraft"),
            "substituted" => {
                fs::rename(&copy, &saved).unwrap();
                copy.clone()
            }
            "moved" => {
                let moved = workspace.join("textures/renamed");
                fs::rename(&copy, &moved).unwrap();
                moved
            }
            "legacy" | "legacy-moved" => {
                let mut legacy: serde_json::Value =
                    serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
                legacy.as_object_mut().unwrap().remove("originals");
                fs::write(&record, legacy.to_string()).unwrap();
                if case == "legacy-moved" {
                    let moved = workspace.join("textures/renamed");
                    fs::rename(&copy, &moved).unwrap();
                    moved
                } else {
                    copy.clone()
                }
            }
            _ => unreachable!(),
        };
        if matches!(case, "extra" | "substituted") {
            fs::create_dir(&suspect).unwrap();
        }
        fs::write(suspect.join("note"), b"preserve").unwrap();
        fs::write(workspace.join("textures/sibling"), b"untouched").unwrap();
        let recorded = fs::read(&record).unwrap();
        for _ in 0..2 {
            assert!(
                restore_with_state(&s.source, || false, &state).is_err(),
                "{case}"
            );
            assert_eq!(fs::read(suspect.join("note")).unwrap(), b"preserve");
            assert_eq!(
                fs::read(workspace.join("textures/sibling")).unwrap(),
                b"untouched"
            );
            assert_eq!(fs::read(&record).unwrap(), recorded);
        }
        let retained = f.0.join("retained");
        let kept = if case.starts_with("legacy") {
            fs::rename(&workspace, &retained).unwrap();
            retained.join(suspect.strip_prefix(&workspace).unwrap())
        } else {
            fs::rename(&suspect, &retained).unwrap();
            retained
        };
        if case == "substituted" {
            fs::rename(&saved, &copy).unwrap();
        }
        assert!(matches!(
            restore_with_state(&s.source, || false, &state).unwrap(),
            RestoreOutcome::CleanedPreparation
        ));
        assert_eq!(fs::read(kept.join("note")).unwrap(), b"preserve");
        assert!(!workspace.exists() && !record.exists() && !s.output.exists());
    }
}
