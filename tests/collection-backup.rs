#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::{
    build::replacement,
    workflow::{Selection, collection},
};
use std::{cell::Cell, fs};

#[test]
fn all_originals_and_complete_backups_must_match_before_installing() {
    let fixture = package::Fixture::new();
    const CASE: &str = "MSFS_TEST_COLLECTION_BACKUP_CHANGE";
    let Ok(case) = std::env::var(CASE) else {
        for case in [
            "before-state",
            "later-source",
            "first-marker",
            "later-marker",
            "protected-staging",
            "protected-state",
            "protected-parent",
        ] {
            let state_home = fixture.0.join(case);
            fs::create_dir(&state_home).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "all_originals_and_complete_backups_must_match_before_installing",
                ])
                .env(CASE, case)
                .env("XDG_STATE_HOME", &state_home)
                .env("LOCALAPPDATA", &state_home)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&result.stdout)
            );
        }
        return;
    };
    let original = ktx2::texture(133, 4096, 8, 2, &[]);
    let first = fixture.package("library/alpha", &[("panel.ktx2", &original)]);
    let later = fixture.package("library/bravo", &[("panel.ktx2", &original)]);
    let library = Selection {
        source: fixture.0.join("library"),
        output: fixture.0.join("backups"),
        cap: 2048,
    };
    let collection = collection::discover(&library.source, || false).unwrap();
    let guard = collection.guard(&library).unwrap();
    let jobs: Vec<_> = collection
        .selections(&library)
        .into_iter()
        .map(|selection| {
            let review = replacement::preview(&selection, || false).unwrap();
            (selection, review.id)
        })
        .collect();
    let injected = Cell::new(false);
    let work = library.output.join(".msfs-downscale-staging");
    let state = msfs_downscale::build::log_directory()
        .unwrap()
        .with_file_name("replacements");
    let publishing = state.join(format!("{}.publishing", jobs[0].1));
    if case == "before-state" {
        let parent = state.parent().unwrap();
        let checkpoints = Cell::new(0);
        let result = replacement::apply_collection(
            &guard,
            &jobs,
            || {
                checkpoints.set(checkpoints.get() + 1);
                if checkpoints.get() == 2 {
                    fs::create_dir_all(parent).unwrap();
                    fs::write(parent.join("BACKUP-COMPLETE"), b"keep").unwrap();
                }
                false
            },
            |_, _| {},
        );
        assert!(matches!(result, Err(e) if e.to_string().contains("retained backup")));
        assert!(!state.exists());
        return;
    }
    let parent_marker = library.output.join("BACKUP-COMPLETE");
    let reports = replacement::apply_collection(
        &guard,
        &jobs,
        || {
            if case == "protected-parent" && !injected.get() && publishing.is_file() {
                fs::write(&parent_marker, b"retained").unwrap();
                injected.set(true);
            }
            false
        },
        |i, phase| {
            if i == 0 && phase.starts_with("Preflight passed") && !injected.get() {
                injected.set(true);
                match case.as_str() {
                    "later-source" => fs::write(later.join("updater-note"), b"keep"),
                    "first-marker" => fs::remove_file(jobs[0].0.output.join("BACKUP-COMPLETE")),
                    "later-marker" => fs::remove_file(jobs[1].0.output.join("BACKUP-COMPLETE")),
                    "protected-staging" => fs::write(work.join("BACKUP-COMPLETE"), b"retained"),
                    "protected-state" => fs::write(state.join("BACKUP-COMPLETE"), b"retained"),
                    _ => unreachable!(),
                }
                .unwrap();
            }
        },
    )
    .unwrap();
    assert!(injected.get());
    let failed = usize::from(case.starts_with("later-"));
    assert!(reports[failed].starts_with("Failed"), "{reports:?}");
    assert!(reports[1 - failed].starts_with("Skipped"), "{reports:?}");
    for package in [first, later] {
        assert!(
            fs::read(package.join("panel.ktx2")).unwrap() == original,
            "installed texture changed: {}",
            package.display()
        );
    }

    let (marker, phase, groups) = match case.as_str() {
        "protected-parent" => (parent_marker, "publishing", &jobs[..1]),
        "protected-staging" => (work.join("BACKUP-COMPLETE"), "published", &jobs[..]),
        "protected-state" => (state.join("BACKUP-COMPLETE"), "published", &jobs[..]),
        _ => return,
    };
    let mut pending = Vec::new();
    for (selection, id) in groups {
        let path = state.join(format!("{id}.{phase}"));
        let record = fs::read(&path).unwrap();
        let preparation: serde_json::Value = serde_json::from_slice(&record).unwrap();
        let child = work.join(preparation["child"].as_str().unwrap());
        let texture =
            std::path::Path::new(selection.source.file_name().unwrap()).join("panel.ktx2");
        let staged = child.join("textures").join(&texture);
        let contents = fs::read(&staged).unwrap();
        assert!(!contents.is_empty());
        assert_eq!(fs::read(&marker).unwrap(), b"retained");
        fs::remove_file(&marker).unwrap();
        let error = replacement::restore_with_report(&selection.source, || {
            // Recovery has opened state; introduce the marker during its backup check.
            if !marker.exists() {
                fs::write(&marker, b"retained").unwrap();
            }
            false
        })
        .unwrap_err();
        assert!(error.to_string().contains("retained backup"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), record);
        assert!(!path.with_extension("json").exists());
        assert_eq!(fs::read(staged).unwrap(), contents);
        assert_eq!(fs::read(&marker).unwrap(), b"retained");
        assert_eq!(selection.output.exists(), phase == "published");
        if phase == "publishing" {
            assert_eq!(
                fs::read(child.join("package/originals").join(&texture)).unwrap(),
                original
            );
        }
        pending.push((selection, path, child, texture));
    }
    fs::remove_file(marker).unwrap();
    for (selection, record, workspace, texture) in pending {
        assert!(matches!(
            replacement::restore_with_report(&selection.source, || false).unwrap(),
            replacement::RestoreOutcome::CleanedPreparation
        ));
        assert!(!record.exists() && !workspace.exists());
        assert!(selection.output.join("BACKUP-COMPLETE").is_file());
        let original_file = selection.output.join("originals").join(texture);
        assert_eq!(fs::read(original_file).unwrap(), original);
    }
}
