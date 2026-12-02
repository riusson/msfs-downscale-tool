#![cfg(all(windows, feature = "bundled-texconv"))]

#[path = "support/ktx2.rs"]
mod ktx2;
#[path = "support/package.rs"]
mod package;

use msfs_downscale::{
    build::{build_with_texconv, converter_formats, plan_id},
    planning::preview_aggressive,
    validation::verify_completed,
};
use std::{fs, process::Command};

fn level(bytes: &[u8], i: usize) -> usize {
    let at = 80 + 24 * i;
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize
}

// First decoded BC4 sample (also the alpha block of BC3 and each BC5 channel).
fn channel(block: &[u8], signed: bool) -> i32 {
    let endpoint = |x: u8| {
        if signed {
            i32::from(x as i8).max(-127)
        } else {
            i32::from(x)
        }
    };
    let (a, b) = (endpoint(block[0]), endpoint(block[1]));
    match i32::from(block[2] & 7) {
        0 => a,
        1 => b,
        i if a > b => ((8 - i) * a + (i - 1) * b) / 7,
        i @ 2..=5 => ((6 - i) * a + (i - 1) * b) / 5,
        6 if signed => -127,
        6 => 0,
        _ if signed => 127,
        _ => 255,
    }
}

fn red_bc3(block: &[u8]) -> i32 {
    let red = |i| i32::from(u16::from_le_bytes([block[i], block[i + 1]]) >> 11) * 255 / 31;
    let (a, b) = (red(8), red(10));
    match block[12] & 3 {
        0 => a,
        1 => b,
        2 => (2 * a + b) / 3,
        _ => (a + 2 * b) / 3,
    }
}

#[test]
fn pinned_converter_preserves_channels_alpha_and_mip_policy() {
    let f = package::Fixture::new();
    let work = f.0.join("shared-work");
    fs::create_dir(&work).unwrap();
    // Deliberately inheritable Everyone:Modify. Never plant or load a test DLL.
    assert!(
        Command::new("icacls")
            .arg(&work)
            .args(["/grant", "*S-1-1-0:(OI)(CI)M"])
            .status()
            .unwrap()
            .success()
    );
    let wrong = f.0.join("wrong-texconv.exe");
    fs::write(&wrong, b"synthetic executable stand-in").unwrap();
    assert!(
        converter_formats(Some(&wrong))
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    assert_eq!(converter_formats(None).unwrap(), [133, 137, 139, 142, 145]);
    for (name, vk, count, premult) in [
        ("bc1", 133, 1, false),
        ("bc3", 137, 1, false),
        ("bc3-srgb", 137, 1, false),
        ("bc3-premult", 137, 1, true),
        ("bc4", 139, 1, false),
        ("bc5", 142, 2, false),
        ("bc7", 145, 1, false),
    ] {
        let kvd = b"\x04\0\0\0k\0v\0";
        let mut bytes = ktx2::texture(vk, 32, 16, count, kvd);
        let dfd = 80 + count as usize * 24;
        bytes[dfd + 15] = u8::from(premult);
        if name == "bc3-srgb" {
            bytes[dfd + 14] = 2;
            bytes[dfd + 31] |= 0x10; // Alpha stays linear.
        }
        let start = level(&bytes, (count - 1) as usize);
        let block_bytes = if matches!(vk, 133 | 139) { 8 } else { 16 };
        for block in bytes[start..].chunks_exact_mut(block_bytes) {
            block.fill(0);
            match vk {
                133 => block[4..].fill(0xff), // transparent selector
                137 => {
                    block[..2].fill(128);
                    block[8..10].copy_from_slice(&0x4000u16.to_le_bytes()); // red = 66
                    if name == "bc3-srgb" {
                        block[8..10].fill(0xff);
                        block[12..].fill(0x44); // alternate white and black
                    }
                }
                139 => {
                    block[1] = 255;
                    let bits = (0..16).fold(0u64, |bits, i| bits | ((i % 2) << (3 * i)));
                    block[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
                }
                142 => {
                    block[..2].fill((-64i8) as u8);
                    block[8..10].fill(48);
                }
                _ => block[0] = 0x40, // valid BC7 mode 6
            }
        }
        let sidecar: &[u8] = if count == 1 {
            br#"{"Flags":[]}"#
        } else {
            br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#
        };
        let sources = [f.package(name, &[("t.ktx2", &bytes), ("t.ktx2.json", sidecar)])];
        let (plan, inventory) = preview_aggressive(&sources, 8, || false).unwrap();
        let dest = f.0.join(format!("{name}-bundle"));
        build_with_texconv(
            &sources,
            8,
            &plan_id(&plan).unwrap(),
            &dest,
            &work,
            None,
            || false,
        )
        .unwrap();
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        verify_completed(&sources, &plan, &inventory, &dest, true).unwrap();
        let package = dest.join(format!(
            "msfs-downscale-8-{}",
            &plan.source_fingerprint[..16]
        ));
        assert_eq!(fs::read(package.join("t.ktx2.json")).unwrap(), sidecar);
        let out = fs::read(package.join("t.ktx2")).unwrap();
        assert_eq!(out[40], if count == 1 { 1 } else { 4 });
        let top = &out[level(&out, 0)..];
        match vk {
            133 => {
                assert!(
                    u16::from_le_bytes([top[0], top[1]]) <= u16::from_le_bytes([top[2], top[3]])
                );
                assert_eq!(top[4] & 3, 3);
            }
            137 => {
                assert!((channel(top, false) - 128).abs() <= 2);
                let expected = if name == "bc3-srgb" { 188 } else { 66 };
                assert!((red_bc3(&top[16..]) - expected).abs() <= 9);
            }
            139 => assert!(
                (channel(&top[8..], false) - 128).abs() <= 10,
                "linear average"
            ),
            142 => {
                assert!((channel(top, true) + 64).abs() <= 3, "signed red");
                assert!((channel(&top[8..], true) - 48).abs() <= 3, "signed green");
            }
            _ => {}
        }
    }
}
