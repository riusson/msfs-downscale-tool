use super::*;
use std::cell::Cell;
use std::fs;
use std::time::Duration;

#[path = "../../tests/support/links.rs"]
mod links;
pub(super) use links::directory_link;

#[cfg(target_os = "linux")]
#[path = "../../tests/support/mount_namespace.rs"]
mod mount_namespace;
#[cfg(target_os = "linux")]
use package::Fixture;

#[cfg(target_os = "linux")]
#[test]
fn fenix_batch_tries_the_next_view_and_confirms_only_the_reviewed_one() {
    use msfs_downscale::build::replacement;
    use rustix::mount::{MountFlags, UnmountFlags, mount_bind, mount_remount, unmount};
    use std::{os::unix::fs::symlink, path::Path};

    let Some(f) = mount_namespace::volume_fixture(
        "fenix_batch_tries_the_next_view_and_confirms_only_the_reviewed_one",
    ) else {
        return;
    };
    let library = Selection {
        source: f.0.join("library"),
        output: f.0.join("jobs"),
        cap: 2048,
    };
    let names = [
        "fnx-aircraft-320",
        "fnx-aircraft-a32x-common",
        "fnx-aircraft-319-321",
    ];
    let big = ktx2::texture(133, 4096, 8, 2, &[]);
    let small = ktx2::texture(133, 512, 8, 2, &[]);
    for (i, (name, title)) in names
        .iter()
        .zip(["Fenix A320", "Fenix A32X Common", "Fenix A319 A321"])
        .enumerate()
    {
        let package = f.package(
            &format!("back/{i}/{name}"),
            &[(
                &format!("textures/{i}.ktx2"),
                if i == 0 { &big } else { &small },
            )],
        );
        let manifest = serde_json::json!({"title":title,"creator":"Fenix Simulations","content_type":"AIRCRAFT","package_version":"1"});
        fs::write(package.join("manifest.json"), manifest.to_string()).unwrap();
    }
    let backing = f.0.join("back");
    let ro = Path::new("/readonly");
    let rw = Path::new("/writable");
    for view in [ro, rw] {
        fs::create_dir(view).unwrap();
        mount_bind(&backing, view).unwrap();
    }
    mount_remount(ro, MountFlags::BIND | MountFlags::RDONLY, "").unwrap();
    let variant = f.0.join("alternate-textures");
    fs::create_dir(&variant).unwrap();
    fs::write(variant.join("0.ktx2"), &big).unwrap();
    let nested = rw.join("0").join(names[0]).join("textures");
    mount_bind(&variant, &nested).unwrap();
    for category in ["a", "z"] {
        let view = library.source.join(category);
        fs::create_dir_all(&view).unwrap();
        for (i, name) in names.iter().enumerate() {
            let root = match (category, i) {
                ("a", 0) => &backing,
                ("z", 0 | 1) => rw,
                _ => ro,
            };
            symlink(root.join(format!("{i}/{name}")), view.join(name)).unwrap();
        }
    }
    let selected = library.source.join("a").join(names[0]);
    let review = |replace, category: &str| {
        let review = batch::preview(&library, replace, &|| false, &|_| {}).unwrap();
        let expected = library.source.join(category).join(names[0]);
        assert!(review.textures.iter().all(|p| p.skip_reason.is_none()));
        let batch = review.batch.unwrap();
        assert_eq!(batch.ready.len(), 1);
        assert!(
            batch.ready[0]
                .label
                .starts_with(&format!("{} [", expected.display()))
        );
        batch
    };
    let overlay = review(false, "a");
    let replace = review(true, "a");
    // Make only z usable after review; confirmation cannot silently switch views.
    unmount(&nested, UnmountFlags::empty()).unwrap();
    let original = backing.join("0").join(names[0]).join("textures");
    mount_bind(&variant, &original).unwrap();
    for (batch, replace) in [(overlay, false), (replace, true)] {
        review(replace, "z");
        let report = batch.run(&library, &|| false, &|_, _| {});
        assert!(!report.contains("Completed —"), "{report}");
    }
    unmount(&original, UnmountFlags::empty()).unwrap();
    mount_bind(&variant, &nested).unwrap();
    let report = review(true, "a").run(&library, &|| false, &|_, _| {});
    assert_eq!(report.matches("Completed — backup:").count(), 1, "{report}");
    assert_ne!(fs::read(original.join("0.ktx2")).unwrap(), big);
    assert_eq!(fs::read(nested.join("0.ktx2")).unwrap(), big);
    replacement::restore(&selected, || false).unwrap();
    assert_eq!(fs::read(original.join("0.ktx2")).unwrap(), big);
    for path in [nested.as_path(), rw, ro] {
        unmount(path, UnmountFlags::empty()).unwrap();
    }
}

// Run collection builds with a private state directory and operation lock.
fn isolated_collection_fixture() -> Option<package::Fixture> {
    const CHILD: &str = "MSFS_TEST_COLLECTION";
    let f = package::Fixture::new();
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return Some(f);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .env("XDG_STATE_HOME", &f.0)
        .env("LOCALAPPDATA", &f.0)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

#[test]
fn desktop_collection_build_backup_barrier_and_restore() {
    let Some(f) = isolated_collection_fixture() else {
        return;
    };
    let bytes = ktx2::texture(133, 4096, 8, 2, &[]);
    let first = f.package("Library/category/alpha", &[("same.ktx2", &bytes)]);
    let second = f.package("Library/bravo", &[("same.ktx2", &bytes)]);
    for package in [&first, &second] {
        fs::write(package.join("unlisted.txt"), b"keep me").unwrap();
    }
    f.package("Library/category/alpha/must-not-scan", &[]);
    let bad = f.package("Library/bad", &[]);
    fs::write(bad.join("layout.json"), b"invalid").unwrap();
    let library = f.0.join("Library");
    let community = f.0.join("Community");
    fs::create_dir(&community).unwrap();
    directory_link(&first, &community.join("alpha"), false);
    directory_link(&second, &community.join("bravo"), true);
    directory_link(&first, &community.join("duplicate"), true);
    directory_link(&bad, &community.join("bad"), false);
    directory_link(&library, &library.join("category/cycle"), true);
    directory_link(&second, &library.join("duplicate"), false);
    directory_link(&f.0.join("nonexistent"), &library.join("broken"), false);
    let sel = |source: &std::path::Path, dst: &str| Selection {
        source: source.into(),
        output: f.0.join(dst),
        cap: 2048,
    };
    let review = |s: &Selection, replace| {
        let r = batch::preview(s, replace, &|| false, &|_| {}).unwrap();
        assert!(
            r.summary.contains("2 eligible") && r.blocker.is_none(),
            "{}",
            r.summary
        );
        let skipped = &r.batch.as_ref().unwrap().skipped;
        assert!(skipped.iter().any(|s| s.contains("bad")));
        assert!(skipped.iter().any(|s| s.contains("duplicate")));
        assert!(!skipped.iter().any(|s| s.contains("must-not-scan")));
        assert!(r.textures.iter().any(|p| p.name.starts_with("bravo — ")
            && p.rows.iter().any(|r| r.starts_with("same.ktx2\n"))));
        r.batch.unwrap()
    };
    let category = library.join("empty-category");
    fs::create_dir(&category).unwrap();
    let state = msfs_downscale::build::log_directory()
        .unwrap()
        .with_file_name("replacements");
    fs::create_dir_all(state.parent().unwrap()).unwrap();
    let s = sel(&library, "redirected-state");
    let batch = review(&s, false);
    let redirected = Cell::new(false);
    let report = batch.run(&s, &|| false, &|phase, _| {
        if phase.contains("Building the reviewed inactive pack") && !redirected.replace(true) {
            directory_link(&category, &state, true);
        }
    });
    assert!(
        redirected.get() && !report.contains("Completed") && report.contains("overlap"),
        "{report}"
    );
    assert!(!category.join("lock").exists());
    #[cfg(windows)]
    fs::remove_dir(&state).unwrap();
    #[cfg(unix)]
    fs::remove_file(&state).unwrap();

    for (source, dest) in [(&community, "linked-packs"), (&library, "library-packs")] {
        let s = sel(source, dest);
        let counts = std::cell::RefCell::new(Vec::new());
        let report = review(&s, false).run(&s, &|| false, &|_, writes| {
            if let Some(writes) = writes {
                counts
                    .borrow_mut()
                    .push((writes.completed_textures, writes.total_textures));
            }
        });
        assert_eq!(counts.into_inner(), [(0, 1), (1, 1), (0, 1), (1, 1)]);
        assert_eq!(
            report.matches("Completed — inactive pack").count(),
            2,
            "{report}"
        );
        for dir in fs::read_dir(&s.output)
            .unwrap()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        {
            assert!(
                dir.path().join("manifest.json").is_file()
                    && fs::metadata(dir.path().join("same.ktx2")).unwrap().len()
                        < bytes.len() as u64
            );
        }
        let again = batch::preview(&s, false, &|| false, &|_| {}).unwrap();
        assert!(
            again.blocker.is_some()
                && again
                    .batch
                    .unwrap()
                    .skipped
                    .iter()
                    .any(|s| s.contains("already exists"))
        );
        for root in [&first, &second] {
            assert_eq!(fs::read(root.join("same.ktx2")).unwrap(), bytes);
        }
    }
    assert_eq!(
        fs::canonicalize(community.join("alpha")).unwrap(),
        fs::canonicalize(&first).unwrap()
    );
    assert_eq!(
        fs::canonicalize(community.join("bravo")).unwrap(),
        fs::canonicalize(&second).unwrap()
    );

    // A staging alias into another package must not let either mode write through it.
    let s = sel(&community, "unsafe");
    fs::create_dir(&s.output).unwrap();
    directory_link(&second, &s.output.join(".msfs-downscale-staging"), true);
    for replace in [false, true] {
        let r = batch::preview(&s, replace, &|| false, &|_| {}).unwrap();
        assert!(
            r.blocker.is_some()
                && r.batch
                    .unwrap()
                    .skipped
                    .iter()
                    .any(|s| s.contains("overlap")),
            "{}",
            r.summary
        );
    }
    let s = sel(&library, "cancelled-packs");
    // A package-free category is still part of the selected library.
    let outside = sel(&library, "external-packs");
    fs::create_dir(&outside.output).unwrap();
    let overlay_review = review(&outside, false);
    let replacement_review = review(&outside, true);
    directory_link(
        &category,
        &outside.output.join(".msfs-downscale-staging"),
        true,
    );
    for replace in [false, true] {
        let r = batch::preview(&outside, replace, &|| false, &|_| {}).unwrap();
        assert!(
            r.blocker.is_some()
                && r.batch
                    .unwrap()
                    .skipped
                    .iter()
                    .any(|s| s.contains("overlap")),
            "{}",
            r.summary
        );
    }
    for confirmed in [overlay_review, replacement_review] {
        let report = confirmed.run(&outside, &|| false, &|_, _| {});
        assert!(
            !report.contains("Completed") && report.contains("overlap"),
            "{report}"
        );
        assert_eq!(fs::read_dir(&category).unwrap().count(), 0);
    }
    let cancel = Cell::new(false);
    let report = review(&s, false).run(&s, &|| cancel.get(), &|msg, _| {
        if msg.starts_with("2 / 2") {
            cancel.set(true);
        }
    });
    assert_eq!(
        report.matches("Completed — inactive pack").count(),
        1,
        "{report}"
    );
    assert!(report.contains("Cancelled"));

    let s = sel(&community, "failed-backups");
    let injected = Cell::new(false);
    let report = review(&s, true).run(&s, &|| false, &|msg, _| {
        if msg.starts_with("2 / 2") && msg.contains("Verifying published full-folder backup") {
            for entry in fs::read_dir(&s.output).unwrap().flatten() {
                let unlisted = entry.path().join("originals/bravo/unlisted.txt");
                if unlisted.exists() {
                    fs::write(unlisted, b"tampered").unwrap();
                    injected.set(true);
                }
            }
        }
    });
    assert!(injected.get() && report.contains("Failed"), "{report}");
    for root in [&first, &second] {
        assert_eq!(fs::read(root.join("same.ktx2")).unwrap(), bytes);
    }
    let s = sel(&community, "verified-backups");
    let report = review(&s, true).run(&s, &|| false, &|_, _| {});
    assert_eq!(report.matches("Completed — backup:").count(), 2, "{report}");
    for root in [&first, &second] {
        assert_ne!(fs::read(root.join("same.ktx2")).unwrap(), bytes);
        let backup = msfs_downscale::build::replacement::restore(root, || false).unwrap();
        assert_eq!(fs::read(root.join("same.ktx2")).unwrap(), bytes);
        assert_eq!(
            fs::read(
                backup
                    .join("originals")
                    .join(root.file_name().unwrap())
                    .join("unlisted.txt")
            )
            .unwrap(),
            b"keep me"
        );
    }
    let s = sel(&community, "interrupted-replacement");
    let stop = Cell::new(false);
    let report = review(&s, true).run(&s, &|| stop.get(), &|msg, _| {
        if msg.starts_with("2 / 2")
            && msg.contains("Checking the published backup and installed targets")
        {
            stop.set(true);
        }
    });
    assert_eq!(report.matches("Completed — backup:").count(), 1, "{report}");
    assert!(report.contains("Cancelled"));
    let remaining =
        batch::preview(&sel(&community, "next-backups"), true, &|| false, &|_| {}).unwrap();
    assert!(
        remaining.summary.contains("1 eligible")
            && remaining
                .batch
                .unwrap()
                .skipped
                .iter()
                .any(|s| s.contains("restore the existing replacement")),
        "{}",
        remaining.summary
    );
    let mut changed = 0;
    for root in [&first, &second] {
        if fs::read(root.join("same.ktx2")).unwrap() != bytes {
            changed += 1;
            msfs_downscale::build::replacement::restore(root, || false).unwrap();
        }
        assert_eq!(fs::read(root.join("same.ktx2")).unwrap(), bytes);
    }
    assert_eq!(changed, 1);

    // The usual single-package backup lives beside the package. Its originals
    // must not become collection members after restore removes the active record.
    let single = Selection {
        source: first.clone(),
        output: first.with_file_name("alpha-original-backup"),
        cap: 2048,
    };
    use msfs_downscale::build::replacement;
    let p = replacement::preview(&single, || false).unwrap();
    replacement::apply(&single, &p.id, || false, |_| {}).unwrap();
    replacement::restore(&first, || false).unwrap();
    let retained = single.output.join("originals/alpha");
    let staging = sel(&community, "external-staging");
    fs::create_dir(&staging.output).unwrap();
    directory_link(
        &retained,
        &staging.output.join(".msfs-downscale-staging"),
        true,
    );
    for replace in [false, true] {
        let review = batch::preview(&staging, replace, &|| false, &|_| {}).unwrap();
        assert!(
            review.blocker.is_some()
                && review
                    .batch
                    .unwrap()
                    .skipped
                    .iter()
                    .any(|s| s.contains("backup")),
            "{}",
            review.summary
        );
    }
    directory_link(&retained, &library.join("backup-alias"), true);
    let s = sel(&library, "after-restore");
    let report = review(&s, true).run(&s, &|| false, &|_, _| {});
    assert_eq!(report.matches("Completed — backup:").count(), 2, "{report}");
    assert!(report.contains("inside backup"), "{report}");
    assert_eq!(fs::read(retained.join("same.ktx2")).unwrap(), bytes);
    for package in [&first, &second] {
        replacement::restore(package, || false).unwrap();
    }

    let renamed = f.0.join("Linked");
    fs::create_dir(&renamed).unwrap();
    let link = renamed.join("installed-name");
    directory_link(&first, &link, true);
    let s = sel(&renamed, "renamed-packs");
    let review = batch::preview(&s, false, &|| false, &|_| {}).unwrap();
    assert!(
        review
            .textures
            .iter()
            .any(|p| p.name.starts_with("installed-name — ")
                && p.rows.iter().any(|r| r.starts_with("same.ktx2\n")))
    );
    assert!(
        review
            .batch
            .unwrap()
            .run(&s, &|| false, &|_, _| {})
            .contains("Completed")
    );
    let found = msfs_downscale::workflow::collection::discover(&renamed, || false).unwrap();
    let group = found.selections(&s).pop().unwrap();
    assert_eq!(group.source, link);
    group.verify(|| false).unwrap();
    let s = sel(&renamed, "renamed-backups");
    let review = batch::preview(&s, true, &|| false, &|_| {}).unwrap();
    assert!(
        review
            .batch
            .unwrap()
            .run(&s, &|| false, &|_, _| {})
            .contains("Completed")
    );
    replacement::restore(&link, || false).unwrap();
    assert_eq!(fs::read(first.join("same.ktx2")).unwrap(), bytes);

    let s = sel(&renamed, "retarget-backups");
    let review = batch::preview(&s, true, &|| false, &|_| {}).unwrap();
    let retargeted = Cell::new(false);
    let report = review.batch.unwrap().run(&s, &|| false, &|phase, _| {
        if phase.contains("Preflight passed") && !retargeted.replace(true) {
            #[cfg(windows)]
            fs::remove_dir(&link).unwrap();
            #[cfg(unix)]
            fs::remove_file(&link).unwrap();
            directory_link(&second, &link, true);
        }
    });
    assert!(retargeted.get() && report.contains("Failed"), "{report}");
    for package in [&first, &second] {
        assert_eq!(fs::read(package.join("same.ktx2")).unwrap(), bytes);
    }

    // A missing Community sibling cannot be substituted from the backing library.
    let fenix = f.package("fenix-library/fnx-aircraft-320", &[]);
    f.package("fenix-library/fnx-aircraft-a32x-common", &[]);
    directory_link(&fenix, &renamed.join("fnx-aircraft-320"), true);
    f.package("Linked/a-first", &[]);
    let updated = msfs_downscale::workflow::collection::discover(&renamed, || false).unwrap();
    assert!(
        updated
            .skipped
            .iter()
            .any(|s| s.contains("required Fenix package is missing"))
    );
    let updated = updated.selections(&sel(&renamed, "renamed-packs"));
    assert_eq!(updated.len(), 2);
    assert!(
        updated
            .iter()
            .any(|s| s.source == link && s.output == group.output)
    );
}

#[cfg(all(windows, feature = "bundled-texconv"))]
#[test]
fn packaged_notices_include_the_converter_library_and_font_credits() {
    for credit in [
        "Copyright (c) Microsoft Corporation",
        "Microsoft Visual C++ Runtime (x64)",
        "vcomp140.dll",
        "Copyright notices for The Rust Standard Library",
        "Copyright 2013 Google Inc.",
        "Copyright 2011 Canonical Ltd.",
        "Copyright (c) 2014 John Slegers",
        "Source Foundry Authors",
        "Bitstream Vera License",
        "Copyright 2015 The Chromium Authors",
        "LICENSE-LIBM-MIT",
        "LICENSE-UNICODE",
    ] {
        assert!(THIRD_PARTY_NOTICES.contains(credit), "missing {credit}");
    }
}

#[test]
fn collection_texture_pages_include_empty_packages_and_keep_duplicate_paths_separate() {
    let Some(fixture) = isolated_collection_fixture() else {
        return;
    };
    let trim = ktx2::texture(133, 4096, 8, 2, &[]);
    let keep = dds::texture(b"DXT1", 256, 8, 1);
    let excluded = dds::texture(b"DXT3", 2048, 16, 1);
    for id in ["alpha", "bravo"] {
        fixture.package(
            &format!("library/{id}"),
            &[
                ("same.ktx2", &trim),
                ("small.dds", &keep),
                ("unsupported.dds", &excluded),
            ],
        );
    }
    fixture.package("library/empty", &[]);
    let blocked = fixture.package(
        "library/blocked",
        &[("broken.dds", b"no header"), ("trim.ktx2", &trim)],
    );
    package::layout(
        &blocked,
        &[
            ("broken.dds", 9),
            ("missing.ktx2", 16),
            ("missing.ktx2.json", 2),
            ("trim.ktx2", trim.len() as u64),
        ],
    );
    let library = Selection {
        source: fixture.0.join("library"),
        output: fixture.0.join("packs"),
        cap: 2048,
    };
    for replace in [true, false] {
        let review = batch::preview(&library, replace, &|| false, &|_| {}).unwrap();
        let batch = review.batch.as_ref().unwrap();
        assert_eq!(
            batch
                .ready
                .iter()
                .map(|g| g.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "bravo"]
        );
        assert_eq!(batch.skipped.len(), 2);
        assert!(batch.skipped.iter().any(|s| s.contains("broken.dds")));
        assert_eq!(review.textures.len(), 4, "{}", review.summary);
        for id in ["alpha", "bravo", "empty", "blocked"] {
            let package = review
                .textures
                .iter()
                .find(|p| p.name.starts_with(&format!("{id} — ")))
                .unwrap();
            let rows = &package.rows;
            match id {
                "empty" => assert!(rows.is_empty() && package.skip_reason.is_some()),
                "blocked" => {
                    assert!(package.skip_reason.as_ref().unwrap().contains("broken.dds"));
                    assert_eq!(rows.len(), 3);
                    assert!(rows[2].contains("Trim mip levels"));
                    assert!(rows[0].contains("Blocked · Source: unknown · Target: no output"));
                    assert!(
                        rows[1].contains(
                            "missing.ktx2\nExcluded · Source: unknown · Target: no output"
                        )
                    );
                }
                _ => {
                    assert!(package.skip_reason.is_none());
                    assert_eq!(rows.len(), 3);
                    assert!(rows[0].contains(
                        "same.ktx2\nTrim mip levels · Source: 4096 × 8 · Target: 2048 × 4"
                    ));
                    assert!(
                        rows[1]
                            .contains("small.dds\nUnchanged · Source: 256 × 8 · Target: 256 × 8")
                    );
                    assert!(rows[2].contains("unsupported.dds\nExcluded · Source: 2048 × 16 · Target: no output — unsupported DDS FourCC"));
                }
            }
        }
        if !replace {
            let report = review.batch.unwrap().run(&library, &|| false, &|_, _| {});
            assert_eq!(
                report.matches("Completed — inactive pack").count(),
                2,
                "{report}"
            );
            for selection in
                msfs_downscale::workflow::collection::discover(&library.source, || false)
                    .unwrap()
                    .selections(&library)
            {
                let eligible =
                    selection.source.ends_with("alpha") || selection.source.ends_with("bravo");
                assert_eq!(selection.output.exists(), eligible);
            }
        }
    }
}

#[test]
fn session_log_limits_lines_and_long_unicode_messages() {
    let mut log = SessionLog::default();
    for i in 0..SessionLog::LIMIT {
        log.append(&i.to_string());
    }
    log.append(&format!("retry\n{}", "界".repeat(2000)));
    assert_eq!(log.lines.len(), SessionLog::LIMIT);
    assert_eq!(log.lines[0], "2");
    assert_eq!(log.lines[SessionLog::LIMIT - 2], "retry");
    assert!(log.lines.back().unwrap().ends_with('…'));
    assert!(log.lines.back().unwrap().len() <= 4099);
}

#[test]
fn cancelled_preview_does_not_prompt_to_restore_installed_files() {
    let mut desktop = Desktop::new(&egui::Context::default());
    desktop.replace = true;
    for updates_installed_files in [false, true] {
        let (sender, events) = mpsc::channel();
        desktop.worker = Some(Worker {
            events,
            cancel: Arc::new(AtomicBool::new(true)),
            updates_installed_files,
            writes: None,
        });
        sender
            .send(Event::Finished(Err(std::io::ErrorKind::Interrupted.into())))
            .unwrap();
        desktop.receive();
        if updates_installed_files {
            assert!(desktop.status.contains("Restore originals"));
        } else {
            assert_eq!(desktop.status, "Cancelled.");
        }
    }
}

#[test]
fn desktop_job_states_follow_the_reviewed_files() {
    let f = package::Fixture::new();
    let parent = f.0.join("Aircraft été");
    let source = f.package(
        "Aircraft été/test-aircraft",
        &[
            ("a-kept.ktx2", &ktx2::texture(133, 1024, 8, 1, &[])),
            ("panel.ktx2", &ktx2::texture(133, 4096, 8, 1, &[])),
            ("scenery/tile.dds", &dds::dx10(78, 1, 4096, 8, 1)),
        ],
    );
    let output = parent.join("test-aircraft-downscaled-textures-2K");
    let ctx = egui::Context::default();
    let mut desktop = Desktop::new(&ctx);
    desktop.source = source.clone();
    let (wake, updates) = mpsc::channel();
    ctx.set_request_repaint_callback(move |_| {
        let _ = wake.send(());
    });
    let run = |desktop: &mut Desktop, task| {
        desktop.start(&ctx, task);
        while desktop.worker.is_some() {
            // egui coalesces repaint requests until it processes a frame.
            let _ = ctx.run(Default::default(), |_| desktop.receive());
            if desktop.worker.is_some() {
                updates.recv_timeout(Duration::from_secs(10)).unwrap();
            }
        }
    };
    run(&mut desktop, Task::Aircraft);
    assert_eq!(desktop.output, output);
    desktop.cap = 1024;
    desktop.update_destination();
    assert_eq!(
        desktop.output,
        parent.join("test-aircraft-downscaled-textures-1K")
    );
    desktop.cap = 2048;
    desktop.update_destination();
    assert_eq!(
        desktop.aircraft.as_ref().unwrap().selected,
        "not the package ID"
    );
    run(&mut desktop, Task::Preview);
    let resize = desktop.review.as_ref().unwrap();
    for path in ["panel.ktx2", "scenery/tile.dds"] {
        assert!(
            desktop.textures[0]
                .rows
                .iter()
                .any(|r| r.contains("Resize with texconv")
                    && r.contains("Source: 4096 × 8 · Target: 2048 × 4")
                    && r.starts_with(path)),
            "{path}"
        );
    }
    assert!(resize.summary.contains("Unchanged: 1"));
    assert!(!output.exists());
    #[cfg(all(windows, feature = "bundled-texconv"))]
    {
        assert!(resize.blocker.is_none());
        let id = resize.id.clone();
        run(&mut desktop, Task::Build(id));
        assert!(desktop.verified, "{}", desktop.status);
        run(&mut desktop, Task::Verify);
        assert!(desktop.verified, "{}", desktop.status);
        assert!(
            desktop
                .status
                .contains("Resized texture checksums match. Converter identity: unknown.")
        );
        assert!(output.join("panel.ktx2").is_file() && !output.join("build-report.json").exists());
        let tile = fs::read(output.join("scenery/tile.dds")).unwrap();
        assert_eq!(&tile[128..132], &78u32.to_le_bytes()); // BC3_UNORM_SRGB
        fs::rename(&output, parent.join("verified-resize")).unwrap();
    }
    #[cfg(not(all(windows, feature = "bundled-texconv")))]
    assert!(
        resize
            .blockers
            .iter()
            .any(|r| r.contains("packaged Windows GUI"))
    );

    f.package(
        "Aircraft été/test-aircraft",
        &[
            ("panel.ktx2", &ktx2::texture(133, 4096, 8, 2, &[])),
            ("panel.ktx2.json", b"{}"),
            ("a-kept.ktx2", &ktx2::texture(133, 1024, 8, 1, &[])),
            ("scenery/tile.dds", &dds::texture(b"DXT1", 4096, 8, 2)),
        ],
    );
    run(&mut desktop, Task::Preview);
    let ready = desktop.review.as_ref().unwrap();
    assert!(ready.blocker.is_none());
    let id = ready.id.clone();
    for stop_after_first_write in [true, false] {
        let cancel = Cell::new(false);
        let counts = std::cell::RefCell::new(Vec::new());
        let result = Task::Build(id.clone()).run(
            Selection {
                source: source.clone(),
                output: output.clone(),
                cap: 2048,
            },
            || cancel.get(),
            |stage, writes| {
                if let Some(writes) = writes {
                    assert_eq!(writes.total_textures, 2);
                    counts.borrow_mut().push(writes.completed_textures);
                    cancel.set(stop_after_first_write && writes.completed_textures == 1);
                } else if stage.starts_with("Verifying") {
                    assert_eq!(*counts.borrow(), [0, 1, 2]);
                    cancel.set(true);
                }
            },
        );
        assert!(result.is_err() && cancel.get() && !output.exists());
        if stop_after_first_write {
            assert_eq!(counts.into_inner(), [0, 1]);
        }
    }
    fs::write(
        source.join("manifest.json"),
        br#"{"package_version":"2.0"}"#,
    )
    .unwrap();
    run(&mut desktop, Task::Build(id));
    assert!(desktop.status.contains("plan ID differs"));
    assert!(desktop.review.is_none() && !desktop.verified && !output.exists());
    run(&mut desktop, Task::Preview);
    let id = desktop.review.as_ref().unwrap().id.clone();
    run(&mut desktop, Task::Build(id));
    assert!(desktop.verified, "{}", desktop.status);
    assert!(
        desktop
            .log
            .lines
            .iter()
            .any(|line| line.contains("plan ID differs"))
    );
    assert_eq!(desktop.textures[0].rows.len(), 3);
    assert!(
        desktop
            .status
            .starts_with("Pack created and verified. It is not enabled yet.")
    );
    run(&mut desktop, Task::Verify);
    assert!(desktop.verified);
    assert!(output.join("scenery/tile.dds").is_file());
    assert!(desktop.status.starts_with("Existing pack verified"));
    fs::write(output.join("plan.json"), b"broken").unwrap();
    run(&mut desktop, Task::Verify);
    assert!(!desktop.verified && desktop.status.contains("plan.json"));
    desktop.replace = true;
    desktop.update_destination();
    assert!(desktop.review.is_none() && desktop.textures.is_empty());
    assert_eq!(desktop.output, parent.join("test-aircraft-original-backup"));
    let panel = source.join("panel.ktx2");
    let original = fs::read(&panel).unwrap();
    run(&mut desktop, Task::PreviewReplacement);
    let reviewed = desktop.review.as_ref().unwrap();
    assert!(reviewed.blocker.is_none() && reviewed.summary.contains("Full backup:"));
    assert_eq!(desktop.textures[0].rows.len(), 3);
    assert!(
        reviewed
            .rows
            .iter()
            .any(|line| line.contains("panel.ktx2.json"))
    );
    let id = reviewed.id.clone();
    let counts = std::cell::RefCell::new(Vec::new());
    let cancelled = Cell::new(false);
    let interrupted = Task::Replace(id.clone()).run(
        Selection {
            source: source.clone(),
            output: desktop.output.clone(),
            cap: desktop.cap,
        },
        || cancelled.get(),
        |_, writes| {
            if let Some(p) = writes {
                assert_eq!(p.total_textures, 2);
                counts.borrow_mut().push(p.completed_textures);
                cancelled.set(p.completed_textures == 1);
            }
        },
    );
    assert!(interrupted.is_err());
    assert_eq!(*counts.borrow(), [0, 1]);
    assert_eq!(fs::read(&panel).unwrap(), original);
    run(&mut desktop, Task::Replace(id));
    assert!(
        desktop.status.contains("Installed textures replaced"),
        "{}",
        desktop.status
    );
    assert!(fs::metadata(&panel).unwrap().len() < original.len() as u64);
    run(&mut desktop, Task::Restore);
    assert!(
        desktop.status.contains("Original files restored"),
        "{}",
        desktop.status
    );
    assert_eq!(fs::read(panel).unwrap(), original);
}
