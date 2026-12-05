#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/links.rs"]
mod links;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::{
    build::replacement,
    workflow::{Selection, collection},
};
use std::fs;

#[test]
fn restored_copies_remain_protected_after_marker_loss() {
    let fixture = package::Fixture::new();
    const CHILD: &str = "MSFS_TEST_DAMAGED_BACKUP";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "restored_copies_remain_protected_after_marker_loss",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("XDG_STATE_HOME", &fixture.0)
            .env("LOCALAPPDATA", &fixture.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let original = ktx2::texture(133, 4096, 8, 2, &[]);
    let package = fixture.package("Community/aircraft", &[("panel.ktx2", &original)]);
    let backup = Selection {
        source: package.clone(),
        output: fixture.0.join("my custom snapshot"),
        cap: 2048,
    };
    let review = replacement::preview(&backup, || false).unwrap();
    replacement::apply(&backup, &review.id, || false, |_| {}).unwrap();
    replacement::restore(&package, || false).unwrap();
    fs::remove_file(backup.output.join("BACKUP-COMPLETE")).unwrap();
    let copy = backup.output.join("originals/aircraft");
    let library = Selection {
        source: fixture.0.join("Community"),
        output: fixture.0.join("output"),
        cap: 2048,
    };
    fixture.package("Community/originals/ambiguous", &[]);
    let nested = fixture.package("Community/vendor/originals/aircraft-types/jet", &[]);
    links::directory_link(&backup.output, &library.source.join("backup-link"), true);
    links::directory_link(&copy, &library.source.join("direct-link"), true);
    let found = collection::discover(&library.source, || false).unwrap();
    let groups = found.selections(&library);
    let sources: Vec<_> = groups.iter().map(|s| &s.source).collect();
    assert_eq!(sources, [&package, &nested]);
    for skipped in ["backup-link", "direct-link", "originals"] {
        let name = library.source.join(skipped).display().to_string();
        assert!(
            found
                .skipped
                .iter()
                .any(|message| message.starts_with(&name)
                    && message.contains("possible retained backup")),
            "{:?}",
            found.skipped
        );
    }
    let unsafe_destination = Selection {
        output: copy.join("new-output"),
        ..library.clone()
    };
    assert!(
        matches!(found.guard(&unsafe_destination), Err(error) if error.to_string().contains("backup"))
    );
    assert!(!unsafe_destination.output.exists());
    let guard = found.guard(&library).unwrap();
    let overlay = &groups[0];
    let preview = overlay
        .preview(&library.output.join(".msfs-downscale-staging"), || false)
        .unwrap();
    let marker = library.output.join("BACKUP-COMPLETE");
    let error = guard
        .build(overlay, &preview.id, |phase| {
            if phase == msfs_downscale::build::BuildPhase::BeforePublish {
                fs::write(&marker, b"retained").unwrap();
            }
            false
        })
        .unwrap_err();
    assert!(error.to_string().contains("retained backup"), "{error}");
    assert!(!overlay.output.exists());
    fs::remove_file(marker).unwrap();
    let mut jobs = Vec::new();
    for selection in groups {
        let preview = replacement::preview(&selection, || false).unwrap();
        if preview.blockers.is_empty() {
            jobs.push((selection, preview.id));
        }
    }
    let report = replacement::apply_collection(&guard, &jobs, || false, |_, _| {}).unwrap();
    assert_eq!(report.len(), 1);
    assert!(report[0].starts_with("Completed"), "{report:?}");
    assert!(fs::read(package.join("panel.ktx2")).unwrap() != original);
    assert!(fs::read(copy.join("panel.ktx2")).unwrap() == original);
}
