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
            "later-source",
            "first-marker",
            "later-marker",
            "protected-staging",
        ] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "all_originals_and_complete_backups_must_match_before_installing",
                ])
                .env(CASE, case)
                .env("XDG_STATE_HOME", &fixture.0)
                .env("LOCALAPPDATA", &fixture.0)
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
    let reports = replacement::apply_collection(
        &guard,
        &jobs,
        || false,
        |i, phase| {
            if i == 0 && phase.starts_with("Preflight passed") && !injected.replace(true) {
                match case.as_str() {
                    "later-source" => fs::write(later.join("updater-note"), b"keep"),
                    "first-marker" => fs::remove_file(jobs[0].0.output.join("BACKUP-COMPLETE")),
                    "later-marker" => fs::remove_file(jobs[1].0.output.join("BACKUP-COMPLETE")),
                    "protected-staging" => fs::write(
                        library
                            .output
                            .join(".msfs-downscale-staging/BACKUP-COMPLETE"),
                        b"retained",
                    ),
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
}
