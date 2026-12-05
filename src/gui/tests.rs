use super::*;
use std::cell::Cell;
use std::fs;
use std::time::Duration;

#[cfg(all(windows, feature = "bundled-texconv"))]
#[test]
fn packaged_notices_include_the_converter_library_and_font_credits() {
    for credit in [
        "Copyright (c) Microsoft Corporation",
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
fn desktop_job_states_follow_the_reviewed_files() {
    let f = package::Fixture::new();
    let parent = f.0.join("Aircraft été");
    let source = f.package(
        "Aircraft été/test-aircraft",
        &[
            ("a-kept.ktx2", &ktx2::texture(133, 1024, 8, 1, &[])),
            ("panel.ktx2", &ktx2::texture(133, 4096, 8, 1, &[])),
            ("chain.ktx2", &ktx2::texture(139, 3072, 8, 2, &[])),
            ("chain.ktx2.json", br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#),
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
    for path in ["test-aircraft/panel.ktx2", "test-aircraft/scenery/tile.dds"] {
        assert!(
            resize
                .rows
                .iter()
                .any(|r| r.contains("Resize to 2048 × 4") && r.contains(path)),
            "{path}"
        );
    }
    assert!(resize.summary.contains("Unchanged: 1"));
    #[cfg(target_os = "linux")]
    assert!(resize.rows.iter().any(|r| {
        r.contains("Retain 1536 × 4 and generate 10 smaller mips with Linux CPU encoder")
    }));
    assert!(!output.exists());
    #[cfg(any(
        all(windows, feature = "bundled-texconv"),
        all(target_os = "linux", feature = "linux-encoder")
    ))]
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
    #[cfg(not(any(
        all(windows, feature = "bundled-texconv"),
        all(target_os = "linux", feature = "linux-encoder")
    )))]
    assert!(
        resize
            .blockers
            .iter()
            .any(|r| r.contains("packaged Windows GUI")
                || r.contains("scripts/build-linux.sh")
                || r.contains("build this plan on Windows"))
    );

    f.package(
        "Aircraft été/test-aircraft",
        &[
            ("panel.ktx2", &ktx2::texture(133, 4096, 8, 2, &[])),
            ("scenery/tile.dds", &dds::texture(b"DXT1", 4096, 8, 2)),
        ],
    );
    run(&mut desktop, Task::Preview);
    let ready = desktop.review.as_ref().unwrap();
    assert!(ready.blocker.is_none());
    let id = ready.id.clone();
    let cancel = Cell::new(false);
    let result = Task::Build(id.clone()).run(
        Selection {
            source: source.clone(),
            output: output.clone(),
            cap: 2048,
        },
        || cancel.get(),
        |stage| cancel.set(stage.starts_with("Verifying")),
    );
    assert!(result.is_err() && cancel.get() && !output.exists());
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
    assert!(desktop.review.is_none());
    assert_eq!(desktop.output, parent.join("test-aircraft-original-backup"));
    let panel = source.join("panel.ktx2");
    let original = fs::read(&panel).unwrap();
    run(&mut desktop, Task::PreviewReplacement);
    let reviewed = desktop.review.as_ref().unwrap();
    assert!(reviewed.blocker.is_none() && reviewed.summary.contains("Full backup:"));
    let id = reviewed.id.clone();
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
