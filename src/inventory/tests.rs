use super::*;
use serde_json::json;
use std::fs;

use crate::synthetic_package::{Fixture, layout};

// Deliberately no level index/payload: these are raw header observations only.
fn header() -> [u8; 80] {
    let mut h = [0; 80];
    h[..12].copy_from_slice(b"\xABKTX 20\xBB\r\n\x1A\n");
    for (offset, value) in [(12, 987u32), (20, 4096), (24, 512), (40, 4)] {
        h[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    h
}

#[test]
fn display_title_bounds_normalized_unicode_and_skips_non_strings() {
    let f = Fixture::new();
    let root = f.package("source", &[]);
    let read = |manifest: &str| {
        fs::write(root.join("manifest.json"), format!("\u{feff}{manifest}")).unwrap();
        package_title(&root)
    };
    let deep = format!("{}0{}", "[".repeat(256), "]".repeat(256));
    assert_eq!(
        read(&format!(
            r#"{{"other":{deep},"title":"  \tAir\u00a0  été\n "}}"#
        ))
        .unwrap(),
        Some("Air été".into())
    );
    let many_words = r"飛 \t ".repeat(10_000);
    let title = read(&format!(r#"{{"title":"{many_words}"}}"#))
        .unwrap()
        .unwrap();
    assert_eq!(title, "飛 ".repeat(TITLE_LIMIT_CHARS / 2).trim_end());
    let long_word = "飛".repeat(TITLE_LIMIT_CHARS + 1);
    assert_eq!(
        read(&format!(r#"{{"title":"{long_word}"}}"#)).unwrap(),
        Some("飛".repeat(TITLE_LIMIT_CHARS))
    );
    assert_eq!(read("{}").unwrap(), None);
    for value in [
        "null",
        "true",
        "-1",
        "1",
        "2.5",
        "\" \\n \"",
        &deep,
        &format!("{{\"nested\":{deep}}}"),
    ] {
        assert_eq!(read(&format!(r#"{{"title":{value}}}"#)).unwrap(), None);
    }
    assert!(read(r#"{"title":{"bad":[1,]}}"#).is_err());
}

#[test]
fn selected_layout_is_the_namespace_and_snapshot_is_repeatable() {
    let f = Fixture::new();
    let texture = "Liveries/Bleu été/T.KtX2";
    let companion = "Liveries/Bleu été/t.ktx2.JSON";
    let root = f.package(
        "Avión local",
        &[
            (texture, &header()),
            (companion, b"abc"),
            ("Model/m.glb", b"model"),
            ("x.DDS", b"dds"),
        ],
    );
    fs::write(root.join("unlisted.ktx2"), b"ignore").unwrap();
    f.package("neighbor-repaint", &[("unexpected.ktx2", b"invalid")]);
    f.package("neighbor-overlay", &[("generated.ktx2", b"invalid")]);
    let extra = f.package("another", &[("config.cfg", b"anchor")]);
    let a = scan_packages(&[root.clone(), extra.clone()], None).unwrap();
    let b = scan_packages(&[extra, root], None).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.packages.len(), 2);
    let p = &a.packages["Avión local"];
    assert_eq!(p.package_version, "9.1");
    assert_eq!(p.textures.len(), 1);
    assert_eq!(
        p.textures[texture],
        Texture {
            dimensions: Dimensions {
                width: 4096,
                height: 512
            },
            mip_count: 4,
            vk_format: 987,
        }
    );
    assert_eq!(p.files.len(), 6);
    assert_eq!(p.files[texture].sidecar.as_deref(), Some(companion));
    assert_eq!(p.files[companion].kind, FileKind::Sidecar);
    assert_eq!(
        p.files[companion].sha256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(p.files["Model/m.glb"].kind, FileKind::Anchor);
    assert_eq!(p.files["x.DDS"].kind, FileKind::Dds);
    assert_eq!(p.files["manifest.json"].kind, FileKind::Manifest);
    assert_eq!(p.files["layout.json"].kind, FileKind::Layout);
    validate_overlay_mapping(&a, &[("Avión local", texture)]).unwrap();
    let encoded = serde_json::to_string(&a).unwrap();
    assert!(!encoded.contains("msfs-synthetic-") && !encoded.contains("not the package ID"));
    assert_eq!(serde_json::from_str::<Inventory>(&encoded).unwrap(), a);
}

#[test]
fn rejects_unsafe_virtual_paths_on_every_host() {
    for path in [
        "",
        "/x",
        "a/",
        "a//b",
        ".",
        "x/../y",
        "./x",
        "C:x",
        "D:/x",
        r"a\b",
        r"\\host\share",
        "x:stream",
        "x.",
        "dir /ok",
        "x\0y",
        "prn.txt",
        "COM¹",
        "x/LpT9.log",
        "NUL .bin",
        "x?",
    ] {
        assert!(validate_virtual_path(path).is_err(), "{path:?}");
    }
    validate_virtual_path("SimObjects/Avión １/été.A").unwrap();
    let f = Fixture::new();
    let root = f.package("base", &[]);
    layout(&root, &[("../private-name", 0)]);
    let err = scan_packages(&[root], None).unwrap_err();
    assert_eq!(err.to_string(), "unsafe virtual path");
    assert!(err.local_path.is_none());
}

#[test]
fn rejects_duplicate_ids_and_invalid_namespaces_within_a_package() {
    let f = Fixture::new();
    let base = f.package("a/base", &[("K.ktx2", &header())]);
    let same_id = f.package("c/BASE", &[]);
    assert_eq!(
        scan_packages(&[base.clone(), same_id], None)
            .unwrap_err()
            .to_string(),
        "ambiguous package identifier"
    );
    let sources = std::slice::from_ref(&base);
    for entries in [
        vec![("K.ktx2", 80), ("K.ktx2", 80)],
        vec![("K.ktx2", 80), ("K.KTX2", 80)],
        vec![("Layout.JSON", 0)],
    ] {
        layout(&base, &entries);
        assert_eq!(
            scan_packages(sources, None).unwrap_err().to_string(),
            "case-insensitive layout path collision"
        );
    }
    for entries in [
        vec![("Model/file", 0), ("MODEL", 0)],
        vec![("MANIFEST.JSON/file", 0)],
        vec![("layout.json/file", 0)],
    ] {
        layout(&base, &entries);
        assert_eq!(
            scan_packages(sources, None).unwrap_err().to_string(),
            "layout file also maps to a directory"
        );
    }
    let size = fs::metadata(base.join("manifest.json")).unwrap().len();
    layout(&base, &[("manifest.json", size)]);
    assert_eq!(
        scan_packages(sources, None).unwrap().packages["base"]
            .files
            .len(),
        2
    );
}

#[test]
fn shared_source_entries_are_fingerprinted_but_are_not_proposed_writes() {
    let f = Fixture::new();
    let common: &[(&str, &[u8])] = &[
        ("model.cfg", b"abc"),
        ("model.glb", b"def"),
        ("orphan.ktx2.json", b"{}"),
        ("unused.dds", b"dds"),
    ];
    let mut entries = common.to_vec();
    let h = header();
    entries.extend([("folder", b"abc".as_slice()), ("p.ktx2", &h)]);
    let a = f.package("a", &entries);
    let mut entries = common.to_vec();
    entries.push(("folder/nested", b"abc"));
    let b = f.package("b", &entries);
    let sources = [a, b];
    let inv = scan_packages(&sources, None).unwrap();
    validate_overlay_mapping(&inv, &[("a", "p.ktx2")]).unwrap();
    for (id, root) in [("a", &sources[0]), ("b", &sources[1])] {
        assert!(
            common
                .iter()
                .all(|(p, _)| inv.packages[id].files.contains_key(*p))
        );
        fs::write(root.join("model.cfg"), b"ABC").unwrap();
        assert!(revalidate_sources(&sources, &inv.source_fingerprint, None).is_err());
        fs::write(root.join("model.cfg"), b"abc").unwrap();
    }
    for bad in [[("b", "unused.dds")], [("x", "p.ktx2")], [("a", "P.KTX2")]] {
        assert!(validate_overlay_mapping(&inv, &bad).is_err());
    }
}

#[test]
fn ambiguous_texture_blocks_only_affected_replacements_even_if_one_owner_is_kept() {
    let f = Fixture::new();
    let a = f.package("a", &[("K.ktx2", &header()), ("solo.ktx2", &header())]);
    let b = f.package("b", &[("K.KTX2", &header())]);
    let inv = scan_packages(&[b.clone(), a.clone()], None).unwrap();
    assert_eq!(inv, scan_packages(&[a, b], None).unwrap());
    validate_overlay_mapping(&inv, &[("a", "solo.ktx2")]).unwrap();
    let first = ("a", "K.ktx2");
    let second = ("b", "K.KTX2");
    for proposal in [vec![first], vec![first, second], vec![second, first]] {
        let err = validate_overlay_mapping(&inv, &proposal).unwrap_err();
        assert_eq!(err.to_string(), "ambiguous texture destination");
        assert_eq!(err.local_package.as_deref(), Some(first.0));
        assert_eq!(err.local_path.as_deref(), Some(first.1));
    }
}

#[test]
fn sidecars_pair_locally_and_ambiguous_companions_block_proposed_writes() {
    let f = Fixture::new();
    let base = f.package(
        "base",
        &[
            ("Straße.ktx2", &header()),
            ("STRASSE.ktx2.json", b"{}"),
            ("x.ktx2", &header()),
            ("x.ktx2.jſon", b"{}"),
            ("y.ktx2", &header()),
            ("z.ktx2", &header()),
            ("Z.KTX2.JSON", b"{}"),
            ("Té.dds", b"dds"),
            ("té.DDS.Json", b"dds companion"),
        ],
    );
    let other = f.package(
        "other",
        &[("y.ktx2.json", b"foreign"), ("z.ktx2.json", b"foreign")],
    );
    let inv = scan_packages(&[base, other], None).unwrap();
    let files = &inv.packages["base"].files;
    for path in ["Straße.ktx2", "x.ktx2", "y.ktx2"] {
        assert_eq!(files[path].sidecar, None);
    }
    assert_eq!(files["x.ktx2.jſon"].kind, FileKind::Other);
    assert_eq!(files["z.ktx2"].sidecar.as_deref(), Some("Z.KTX2.JSON"));
    assert_eq!(files["Té.dds"].sidecar.as_deref(), Some("té.DDS.Json"));
    for path in ["Straße.ktx2", "x.ktx2", "y.ktx2", "z.ktx2"] {
        assert_eq!(
            validate_overlay_mapping(&inv, &[("base", path)])
                .unwrap_err()
                .to_string(),
            "ambiguous texture sidecar"
        );
    }
}

#[test]
fn old_v1_inventory_remains_readable_but_cannot_establish_ownership() {
    let inv: Inventory = serde_json::from_value(json!({
        "schema_version": "V1", "source_fingerprint": "old",
        "packages": {"base": {"package_version": "1", "textures": {}}}
    }))
    .unwrap();
    assert_eq!(
        validate_overlay_mapping(&inv, &[]).unwrap_err().to_string(),
        "mapping requires a fresh inventory with file records"
    );
}

#[test]
fn rejects_writes_that_conflict_with_directories_in_the_full_inventory() {
    let f = Fixture::new();
    let base = f.package(
        "base",
        &[
            ("Y.ktx2", &header()),
            ("Z.ktx2", &header()),
            ("z.KTX2.JSON", b"{}"),
            ("safe.ktx2", &header()),
        ],
    );
    let other = f.package(
        "another",
        &[
            ("y.KTX2/a.ktx2", &header()),
            ("z.ktx2.json/b.ktx2", &header()),
            ("safe.ktx2x/label.cfg", b"abc"),
        ],
    );
    let inv = scan_packages(&[base, other], None).unwrap();
    validate_overlay_mapping(&inv, &[("base", "safe.ktx2")]).unwrap();
    for (id, texture, conflicting_write) in [
        ("base", "Y.ktx2", "Y.ktx2"),
        ("base", "Z.ktx2", "z.KTX2.JSON"),
        ("another", "y.KTX2/a.ktx2", "y.KTX2/a.ktx2"),
        ("another", "z.ktx2.json/b.ktx2", "z.ktx2.json/b.ktx2"),
    ] {
        let err = validate_overlay_mapping(&inv, &[(id, texture)]).unwrap_err();
        assert!(err.to_string().contains("directory"));
        assert_eq!(err.local_package.as_deref(), Some(id));
        assert_eq!(err.local_path.as_deref(), Some(conflicting_write));
    }
}

#[test]
fn unreadable_entries_are_actionable_locally_but_diagnostics_are_redacted() {
    let f = Fixture::new();
    let root = f.package("private-package", &[("secret.ktx2", b"broken")]);
    let sources = std::slice::from_ref(&root);
    let err = scan_packages(sources, None).unwrap_err();
    assert_eq!(err.to_string(), "truncated KTX2 header");
    assert_eq!(err.local_path.as_deref(), Some("secret.ktx2"));
    assert_eq!(err.local_package.as_deref(), Some("private-package"));
    assert_eq!(format!("{err:?}"), err.to_string());
    fs::write(root.join("secret.ktx2"), [0; 80]).unwrap();
    assert!(
        scan_packages(sources, None)
            .unwrap_err()
            .to_string()
            .contains("size")
    );
    layout(&root, &[("secret.ktx2", 80)]);
    assert!(
        scan_packages(sources, None)
            .unwrap_err()
            .to_string()
            .contains("identifier")
    );
    fs::remove_file(root.join("secret.ktx2")).unwrap();
    let inventory = scan_packages(sources, None).unwrap();
    assert!(
        inventory.packages["private-package"]
            .missing
            .contains("secret.ktx2")
    );
    fs::write(root.join("manifest.json"), "{}").unwrap();
    assert_eq!(
        scan_packages(sources, None)
            .unwrap_err()
            .local_path
            .as_deref(),
        Some("manifest.json")
    );
}

#[test]
fn roots_are_disjoint_in_both_directions_even_before_creation() {
    let f = Fixture::new();
    let base = f.package("Base", &[]);
    let sources = std::slice::from_ref(&base);
    for bad in [
        base.clone(),
        f.0.clone(),
        f.0.join("baSE/New/Staging"),
        f.0.join("tmp/../escape"),
    ] {
        assert!(validate_roots(sources, &[bad]).is_err());
    }
    assert!(validate_roots(&[base.clone(), base], &[]).is_err());
    let output = f.0.join("Base-other/Output");
    let work = f.0.join("New work");
    validate_roots(&[f.0.join("Base")], &[output.clone(), work.clone()]).unwrap();
    assert!(!work.exists());
    assert!(validate_roots(&[f.0.join("Base")], &[output.clone(), output.join("work")]).is_err());
}

#[cfg(unix)]
#[test]
fn resolves_links_and_rejects_escape_case_only_siblings_and_dangling_roots() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let base = f.package("base", &[("inside.cfg", b"abc")]);
    let other = f.package("BASE", &[("outside.cfg", b"xyz")]);
    symlink(&base, f.0.join("alias")).unwrap();
    let sources = std::slice::from_ref(&base);
    assert!(validate_roots(sources, &[f.0.join("alias/new/work")]).is_err());
    symlink(f.0.join("not-existent"), f.0.join("dangling")).unwrap();
    assert!(validate_roots(sources, &[f.0.join("dangling/new")]).is_err());
    symlink("inside.cfg", base.join("contained.cfg")).unwrap();
    layout(&base, &[("contained.cfg", 3)]);
    scan_packages(sources, None).unwrap();
    symlink(other, base.join("escape")).unwrap();
    layout(&base, &[("escape/outside.cfg", 3)]);
    assert!(
        scan_packages(sources, None)
            .unwrap_err()
            .to_string()
            .contains("outside package")
    );
    assert!(open_source_file(&base, "escape/outside.cfg").is_err());
}

#[cfg(windows)]
use windows::junction;

#[cfg(target_os = "linux")]
#[test]
fn source_open_uses_the_held_root_and_refuses_a_replaced_component() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let base = f.package("base", &[("subdir/file.cfg", b"inside")]);
    let outside = f.package("outside", &[("file.cfg", b"outside")]);
    let root = Root::open(&base, false).unwrap();
    symlink(base.join("subdir"), base.join("absolute-link")).unwrap();
    let path = "absolute-link/file.cfg";
    let mut bytes = vec![];
    root.source_file(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"inside");
    let resolved = paths::resolve_file(&root.existing, path).unwrap();
    fs::rename(base.join("subdir"), base.join("original")).unwrap();
    symlink(&outside, base.join("subdir")).unwrap();
    assert!(linux::source_file(&root, &resolved, path).is_err());
    fs::rename(&base, f.0.join("old-root")).unwrap();
    fs::create_dir_all(base.join("subdir")).unwrap();
    fs::write(base.join("subdir/file.cfg"), b"replacement").unwrap();
    assert!(root.source_file("subdir/file.cfg").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn a_fifo_source_entry_is_rejected_without_waiting_for_a_writer() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    use std::sync::mpsc;
    let f = Fixture::new();
    let base = f.package("base", &[]);
    mkfifoat(CWD, base.join("pipe"), Mode::RWXU).unwrap();
    let (result, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = result.send(open_source_file(&base, "pipe").unwrap_err().to_string());
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(3)).unwrap(),
        "source entry is not a regular file"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn classifies_a_socket_without_opening_it_for_data() {
    let f = Fixture::new();
    let root = f.package("base", &[]);
    let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
    // A data open of a socket would fail with ENXIO before its type could be checked.
    let err = open_source_file(&root, "socket").unwrap_err();
    assert_eq!(err.to_string(), "source entry is not a regular file");
}

#[cfg(windows)]
#[test]
fn rejects_junction_escape_and_nonexistent_output_under_aliased_source() {
    let f = Fixture::new();
    let base = f.package("base", &[]);
    let other = f.package("other", &[("outside.cfg", b"abc")]);
    let alias = base.join("Alias été");
    junction(&alias, &other);
    let second = f.0.join("Second alias");
    junction(&second, &other);
    assert_eq!(fs::read(alias.join("outside.cfg")).unwrap(), b"abc");
    assert!(validate_roots(&[alias.clone(), second.clone()], &[]).is_err());
    let third = f.package("independent", &[]);
    let local = std::slice::from_ref(&third);
    assert!(validate_roots(local, &[alias.join("out"), second.join("OUT/deeper")]).is_err());
    validate_roots(local, &[alias.join("out"), second.join("work")]).unwrap();
    assert!(validate_roots(&[other], &[alias.join("new/work")]).is_err());
    layout(&base, &[("Alias été/outside.cfg", 3)]);
    assert!(open_source_file(&base, "Alias été/outside.cfg").is_err());
    assert_eq!(
        scan_packages(&[base], None).unwrap_err().to_string(),
        "source file resolves outside package"
    );
}

#[cfg(windows)]
#[test]
fn rechecks_held_file_identity_after_an_in_package_junction_changes() {
    let f = Fixture::new();
    let root = f.package("base", &[("old/x.cfg", b"old"), ("new/x.cfg", b"new")]);
    let modified = fs::metadata(root.join("old/x.cfg"))
        .unwrap()
        .modified()
        .unwrap();
    File::options()
        .write(true)
        .open(root.join("new/x.cfg"))
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let current = root.join("current");
    junction(&current, &root.join("old"));
    let entry = "current/x.cfg";
    layout(&root, &[(entry, 3)]);
    let error = scan(std::slice::from_ref(&root), |path, _| {
        if path == entry {
            fs::remove_dir(&current).unwrap();
            junction(&current, &root.join("new"));
        }
    })
    .unwrap_err();
    assert_eq!(error.to_string(), "source file changed during inventory");
    assert_eq!(error.local_path.as_deref(), Some(entry));
}

#[cfg(windows)]
#[test]
#[ignore = "set MSFS_TEST_SECOND_VOLUME_DIR to an existing directory on another local volume"]
fn distinct_local_volumes_allow_missing_work_directory() {
    let f = Fixture::new();
    let source = f.package("package", &[]);
    let second = PathBuf::from(
        std::env::var_os("MSFS_TEST_SECOND_VOLUME_DIR")
            .expect("supply a directory on another local volume"),
    );
    let serial = |p: &Path| {
        windows::identity(&windows::directory(p).unwrap())
            .unwrap()
            .0
    };
    assert_ne!(
        serial(&source),
        serial(&second),
        "fixture must use different volumes"
    );
    let work = second.join(f.0.file_name().unwrap()).join("work");
    assert!(!work.exists());
    validate_roots(&[source], std::slice::from_ref(&work)).unwrap();
    assert!(!work.exists());
}

#[test]
fn large_payload_is_hashed_in_bounded_chunks_without_retaining_it() {
    let f = Fixture::new();
    let root = f.package("base", &[("large.ktx2", &header())]);
    let size = 32 * CHUNK + 17;
    File::options()
        .write(true)
        .open(root.join("large.ktx2"))
        .unwrap()
        .set_len(size as u64)
        .unwrap();
    let root = Root::open(&root, false).unwrap();
    let stamp = Stamp::read(&root, "large.ktx2").unwrap();
    let mut sizes = Vec::new();
    let (file, captured) = read_file(&root, "large.ktx2", &stamp, FileKind::Ktx2, &mut |_, n| {
        sizes.push(n);
        Ok(())
    })
    .unwrap();
    assert!(sizes.iter().all(|&n| n <= CHUNK));
    assert_eq!(sizes.iter().sum::<usize>(), size);
    assert_eq!(captured, header());
    assert_eq!(file.size, size as u64);
    let mut expected = Sha256::new();
    expected.update(header());
    for _ in 0..31 {
        expected.update([0; CHUNK]);
    }
    expected.update([0; CHUNK + 17 - 80]);
    assert_eq!(file.sha256, format!("{:x}", expected.finalize()));
}

#[cfg(not(windows))]
#[test]
fn detects_changes_to_current_earlier_and_later_scan_inputs() {
    let f = Fixture::new();
    for target in ["a.cfg", "b.glb", "c.cfg", "layout.json"] {
        let root = f.package(
            target,
            &[
                ("a.cfg", b"first"),
                ("b.glb", &vec![0; CHUNK + 1]),
                ("c.cfg", b"last"),
            ],
        );
        let mut injected = false;
        let err = scan(std::slice::from_ref(&root), |path, _| {
            if path == "b.glb" && !injected {
                fs::write(root.join(target), b"new revision").unwrap();
                injected = true;
            }
        })
        .unwrap_err();
        assert!(injected);
        assert_eq!(err.local_path.as_deref(), Some(target));
        assert!(err.to_string().contains("changed"));
    }
}

#[cfg(windows)]
#[test]
fn windows_holds_inputs_across_packages_and_releases_them_after_scan() {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let f = Fixture::new();
    let first = f.package("first", &[("a.cfg", b"first")]);
    let second = f.package(
        "second",
        &[("b.glb", &vec![0; CHUNK + 1]), ("c.cfg", b"later")],
    );
    let sources = [first.clone(), second.clone()];
    let expected = scan_packages(&sources, None).unwrap();
    let mut checked = false;
    let actual = scan(&sources, |path, _| {
        if path == "b.glb" && !checked {
            for file in [
                first.join("manifest.json"),
                first.join("a.cfg"),
                second.join("layout.json"),
                second.join("b.glb"),
                second.join("c.cfg"),
            ] {
                // Even a same-size in-place update cannot open an input for writing.
                let err = File::options().write(true).open(file).unwrap_err();
                assert_eq!(err.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
            }
            checked = true;
        }
    })
    .unwrap();
    assert!(checked);
    assert_eq!(actual, expected);
    let writer = File::options()
        .write(true)
        .open(second.join("c.cfg"))
        .unwrap();
    let err = scan_packages(&sources, None).unwrap_err();
    assert_eq!(err.local_path.as_deref(), Some("c.cfg"));
    File::options()
        .write(true)
        .open(first.join("a.cfg"))
        .unwrap();
    drop(writer);
    assert_eq!(scan_packages(&sources, None).unwrap(), expected);
}

#[test]
fn build_boundaries_rehash_even_same_size_changes() {
    let f = Fixture::new();
    let root = f.package(
        "base",
        &[
            ("p.ktx2", &header()),
            ("p.ktx2.json", b"{}"),
            ("m.glb", b"model"),
        ],
    );
    let layout_file = root.join("layout.json");
    let mut bytes = fs::read(&layout_file).unwrap();
    bytes.push(b' ');
    fs::write(layout_file, bytes).unwrap();
    let sources = std::slice::from_ref(&root);
    let snapshot = scan_packages(sources, None).unwrap().source_fingerprint;
    revalidate_sources(sources, &snapshot, None).unwrap();
    for name in [
        "manifest.json",
        "layout.json",
        "p.ktx2",
        "p.ktx2.json",
        "m.glb",
    ] {
        let path = root.join(name);
        let original = fs::read(&path).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut changed = original.clone();
        match name {
            "manifest.json" => *changed.iter_mut().find(|n| **n == b'9').unwrap() = b'8',
            "layout.json" => *changed.last_mut().unwrap() = b'\n',
            _ => *changed.last_mut().unwrap() ^= 1,
        }
        assert_eq!(original.len(), changed.len());
        use std::io::Write;
        let mut writer = File::options().write(true).open(&path).unwrap();
        writer.write_all(&changed).unwrap();
        drop(writer);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_eq!(
            revalidate_sources(sources, &snapshot, None)
                .unwrap_err()
                .to_string(),
            "source fingerprint differs from approved snapshot"
        );
        fs::write(path, original).unwrap();
    }
    revalidate_sources(sources, &snapshot, None).unwrap();
}

#[test]
fn throttled_scan_preserves_identity_and_paces_payload_reads() {
    let f = Fixture::new();
    let root = f.package("base", &[("model.glb", &[0; 2048])]);
    let sources = std::slice::from_ref(&root);
    let unlimited = scan_packages(sources, None).unwrap();
    let start = std::time::Instant::now();
    let limited = scan_packages(sources, NonZeroU64::new(32 * 1024)).unwrap();
    assert_eq!(limited, unlimited);
    // 2 KiB at 32 KiB/s alone should take 62.5 ms. Allow for timer granularity.
    assert!(start.elapsed() >= Duration::from_millis(40));
}
